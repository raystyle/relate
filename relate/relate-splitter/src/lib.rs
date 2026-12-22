//! Shared Cypher statement scanner.
//!
//! The one canonical implementation of statement splitting for every
//! Relate surface that accepts multi-statement input: the CLI shell
//! (`relate-cli`) and script execution in the engine
//! (`relate::run_script_wire`). A third consumer, the in-repo TCK
//! runner, left with the corpora's move to the spec harness (ADR-0520:
//! the harness's verifier splits in Python). A single lexical scan
//! backs [`split_statements`], [`split_executable_statements`], and
//! [`input_is_complete`], so they never diverge. A single leading UTF-8
//! byte-order mark is stripped from the input before scanning.

#![forbid(unsafe_code)]

use std::iter::Peekable;
use std::str::Chars;

/// Quote delimiter for backslash-escaped Cypher string literals (`'…'` or `"…"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Quote {
    Single,
    Double,
}

impl Quote {
    fn delimiter(self) -> char {
        match self {
            Self::Single => '\'',
            Self::Double => '"',
        }
    }
}

/// Comment scanning state shared by empty and Cypher fragments.
///
/// While a fragment holds no Cypher tokens yet, only top-level whitespace and
/// `//` or `/* … */` comments can appear — quoted literals always transition
/// the fragment to [`TrailingFragment::Cypher`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CommentState {
    TopLevel,
    LineComment,
    BlockComment,
}

/// Outcome of stepping the comment/terminator submachine.
///
/// `Advanced` carries the resulting [`CommentState`], including
/// [`CommentState::TopLevel`] when a line or block comment closes.
enum CommentStep {
    Advanced(CommentState),
    Terminated,
    TopLevelChar,
}

/// Fragment phase that delegates to the shared comment submachine.
enum CommentOwner {
    Empty,
    Cypher,
}

impl CommentOwner {
    fn wrap(self, comment: CommentState) -> TrailingFragment {
        match self {
            Self::Empty => TrailingFragment::Empty(comment),
            Self::Cypher => TrailingFragment::Cypher(LexState::Comment(comment)),
        }
    }
}

/// Lexical scan state inside a Cypher fragment (outside a dot-command).
///
/// Mirrors the comment and quoted-literal rules of the parser's lexer
/// (`relate_parser`'s `tokenize`: `//` line comments, `/* … */` block
/// comments, `'…'`/`"…"` strings with backslash escapes, and `` `…` ``
/// backtick-quoted identifiers with no escape processing) so that a `;` inside
/// any of them is never treated as a statement terminator. The lexer itself
/// discards byte spans and comment/whitespace text, so it cannot split the
/// original source in place; this scanner applies the same rules while keeping
/// the source verbatim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LexState {
    Comment(CommentState),
    Quoted(Quote),
    Backtick,
}

/// Phase of the pending statement buffer since the last terminator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrailingFragment {
    /// Only whitespace and/or comments have been seen since the last terminator.
    Empty(CommentState),
    /// Top-level Cypher content has been seen; terminates on `;`.
    Cypher(LexState),
    /// A statement-initial top-level `.` or `:` (seen with nothing pending):
    /// line-based CLI command terminated by `\n` or `;`. Preceding comment and
    /// whitespace text is cleared on entry; dot-command arguments are free
    /// text rather than Cypher, so Cypher quote and comment states do not
    /// apply.
    DotCommand,
}

impl Default for TrailingFragment {
    fn default() -> Self {
        Self::Empty(CommentState::TopLevel)
    }
}

/// A statement the scan terminated.
struct Piece {
    text: String,
    /// Whether it holds top-level content other than whitespace and
    /// comments, i.e. something to execute.
    content: bool,
}

/// Statement scanner owning completed pieces, the trailing buffer, and its
/// [`TrailingFragment`] phase so buffer text and phase reset atomically on
/// every terminator.
#[derive(Default)]
struct Scanner {
    /// Statements terminated by a top-level `;` (or a dot-command newline).
    statements: Vec<Piece>,
    /// Trailing text after the last terminator.
    text: String,
    /// Current phase and lexical state of `text`.
    fragment: TrailingFragment,
}

impl Scanner {
    fn emit_current(&mut self) {
        let trimmed = self.text.trim();
        let content = match self.fragment {
            TrailingFragment::Empty(_) => false,
            TrailingFragment::Cypher(_) | TrailingFragment::DotCommand => true,
        };
        if !trimmed.is_empty() {
            self.statements.push(Piece {
                text: trimmed.to_string(),
                content,
            });
        }
        self.text.clear();
        self.fragment = TrailingFragment::default();
    }

    fn open_comment(&mut self, ch: char, chars: &mut Peekable<Chars<'_>>) -> Option<CommentState> {
        if ch != '/' {
            return None;
        }
        if let Some(slash) = chars.next_if_eq(&'/') {
            self.text.push(ch);
            self.text.push(slash);
            Some(CommentState::LineComment)
        } else if let Some(star) = chars.next_if_eq(&'*') {
            self.text.push(ch);
            self.text.push(star);
            Some(CommentState::BlockComment)
        } else {
            None
        }
    }

    fn step_line_comment(&mut self, ch: char) -> CommentState {
        self.text.push(ch);
        if ch == '\n' {
            CommentState::TopLevel
        } else {
            CommentState::LineComment
        }
    }

    fn step_block_comment(&mut self, ch: char, chars: &mut Peekable<Chars<'_>>) -> CommentState {
        self.text.push(ch);
        if ch == '*' && chars.next_if_eq(&'/').is_some() {
            self.text.push('/');
            CommentState::TopLevel
        } else {
            CommentState::BlockComment
        }
    }

    fn step_quoted(&mut self, quote: Quote, ch: char, chars: &mut Peekable<Chars<'_>>) -> LexState {
        self.text.push(ch);
        if ch == quote.delimiter() {
            return LexState::Comment(CommentState::TopLevel);
        }
        if ch == '\\' {
            if let Some(escaped) = chars.next() {
                self.text.push(escaped);
            }
        }
        LexState::Quoted(quote)
    }

    // Backtick identifiers close on the next single backtick: an even
    // backtick run stays inside the identifier (pair-escape in the
    // lexer, toggle here) and an odd run closes it at the same span.
    fn step_backtick(&mut self, ch: char) -> LexState {
        self.text.push(ch);
        if ch == '`' {
            LexState::Comment(CommentState::TopLevel)
        } else {
            LexState::Backtick
        }
    }

    fn step_top_level_content(&mut self, ch: char) -> LexState {
        self.text.push(ch);
        match ch {
            '\'' => LexState::Quoted(Quote::Single),
            '"' => LexState::Quoted(Quote::Double),
            '`' => LexState::Backtick,
            _ => LexState::Comment(CommentState::TopLevel),
        }
    }

    fn step_comment_state(
        &mut self,
        comment: CommentState,
        ch: char,
        chars: &mut Peekable<Chars<'_>>,
    ) -> CommentStep {
        match comment {
            CommentState::LineComment => CommentStep::Advanced(self.step_line_comment(ch)),
            CommentState::BlockComment => CommentStep::Advanced(self.step_block_comment(ch, chars)),
            CommentState::TopLevel => {
                if let Some(opened) = self.open_comment(ch, chars) {
                    CommentStep::Advanced(opened)
                } else if ch == ';' {
                    CommentStep::Terminated
                } else {
                    CommentStep::TopLevelChar
                }
            }
        }
    }

    fn step_comment_owner(
        &mut self,
        owner: CommentOwner,
        comment: CommentState,
        ch: char,
        chars: &mut Peekable<Chars<'_>>,
    ) {
        match self.step_comment_state(comment, ch, chars) {
            CommentStep::Advanced(next) => self.fragment = owner.wrap(next),
            CommentStep::Terminated => self.emit_current(),
            CommentStep::TopLevelChar => match owner {
                CommentOwner::Empty if ch.is_whitespace() => self.text.push(ch),
                CommentOwner::Empty if ch == '.' || ch == ':' => {
                    self.text.clear();
                    self.text.push(ch);
                    self.fragment = TrailingFragment::DotCommand;
                }
                CommentOwner::Empty | CommentOwner::Cypher => {
                    let lex = self.step_top_level_content(ch);
                    self.fragment = TrailingFragment::Cypher(lex);
                }
            },
        }
    }

    fn step_dot_command(&mut self, ch: char) {
        match ch {
            ';' | '\n' => self.emit_current(),
            other => self.text.push(other),
        }
    }

    fn step(&mut self, ch: char, chars: &mut Peekable<Chars<'_>>) {
        match self.fragment {
            TrailingFragment::Empty(comment) => {
                self.step_comment_owner(CommentOwner::Empty, comment, ch, chars);
            }
            TrailingFragment::Cypher(LexState::Comment(comment)) => {
                self.step_comment_owner(CommentOwner::Cypher, comment, ch, chars);
            }
            TrailingFragment::Cypher(LexState::Quoted(quote)) => {
                self.fragment = TrailingFragment::Cypher(self.step_quoted(quote, ch, chars));
            }
            TrailingFragment::Cypher(LexState::Backtick) => {
                self.fragment = TrailingFragment::Cypher(self.step_backtick(ch));
            }
            TrailingFragment::DotCommand => self.step_dot_command(ch),
        }
    }
}

/// Scan `input` into completed statements plus the trailing buffer and final
/// [`TrailingFragment`], honoring string/comment rules. The single scan backs
/// [`split_statements`], [`split_executable_statements`], and
/// [`input_is_complete`] so they never diverge.
///
/// Top-level `;` terminates any statement; a statement-initial top-level `.`
/// or `:` (see [`TrailingFragment::DotCommand`]) also terminates on newline, dropping
/// any preceding comment/whitespace text.
fn scan(input: &str) -> Scanner {
    let input = relate_core::strip_leading_bom(input);
    let mut scanner = Scanner::default();
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        scanner.step(ch, &mut chars);
    }

    scanner
}

/// Split input into statements on semicolons, respecting quoted strings and
/// comments. A `;` inside a `'…'`/`"…"` string, a `` `…` `` backtick
/// identifier, a `// …` line comment, or a `/* … */` block comment is not a
/// terminator. A dot-command — a statement-initial, top-level `.` line — is
/// split on the newline instead, since it is line-based. The trailing fragment
/// drops any preceding comment/whitespace on dot-command entry, so a script
/// whose last line is a dot-command with no trailing newline still terminates
/// that command.
pub fn split_statements(input: &str) -> Vec<String> {
    pieces(input).into_iter().map(|p| p.text).collect()
}

/// [`split_statements`], without the pieces that hold nothing to execute.
///
/// The scanner keeps comment text verbatim, so a comment between two `;`,
/// or after the last one, is a piece of its own. Hosts that execute each
/// statement (script execution in the engine) take only the pieces with
/// content; blank or comment-only input yields no statements.
pub fn split_executable_statements(input: &str) -> Vec<String> {
    pieces(input)
        .into_iter()
        .filter(|p| p.content)
        .map(|p| p.text)
        .collect()
}

fn pieces(input: &str) -> Vec<Piece> {
    let mut scanner = scan(input);
    scanner.emit_current();
    scanner.statements
}

/// Whether `input` is a complete statement ready to execute.
///
/// Used by line-based hosts (the CLI's interactive prompt loop) to decide
/// whether pressing Enter submits the buffer or continues a multi-line
/// statement. Input is complete when it is empty, a
/// single-line dot-command, or a Cypher statement (or statements) terminated by
/// a top-level `;` with no open string/comment and nothing pending afterward.
/// A buffer ending in a statement-initial dot-command (e.g. a comment line then
/// `.begin`) is also complete — the command's newline terminator is implied at
/// end-of-input. It is incomplete while a string or block comment is still
/// open, or while there is unterminated statement content (no trailing top-level
/// `;`).
pub fn input_is_complete(input: &str) -> bool {
    match scan(input).fragment {
        TrailingFragment::Empty(CommentState::TopLevel | CommentState::LineComment)
        | TrailingFragment::DotCommand => true,
        TrailingFragment::Empty(CommentState::BlockComment) | TrailingFragment::Cypher(_) => false,
    }
}

#[cfg(test)]
mod tests;
