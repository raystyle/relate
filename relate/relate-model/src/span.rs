//! Source spans (ADR-0800): a byte range over the statement text, the one
//! position vocabulary the parser, validation and the error channel share.

use std::num::NonZeroU32;

/// A half-open byte range `[start, end)` over the statement text the parser
/// was given. `start` is the node's *anchor* (ADR-0867): where the reference
/// engine reports it, which for an infix, postfix or property expression is
/// its operator token, so a parent's start may lie after a child's. Statement-relative, as the syntax-error positions are. Line and
/// column are never stored: they are derived from the range and the source by
/// [`Span::line_col`].
///
/// The end is stored bit-inverted in a [`NonZeroU32`] (zero only for an end
/// of `u32::MAX`, which no statement reaches: the parser caps the statement
/// at a few MiB), so `Option<Span>` is eight bytes, not twelve — the AST
/// carries one on every expression node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Span {
    start: u32,
    end_inverted: NonZeroU32,
}

impl Span {
    /// The span `[start, end)`. `end >= start` is the caller's invariant,
    /// asserted in debug builds: an inverted range is a bug to surface, not
    /// one to repair. `end` is below `u32::MAX`.
    pub fn new(start: u32, end: u32) -> Self {
        debug_assert!(end >= start, "inverted span {start}..{end}");
        Span {
            start,
            end_inverted: NonZeroU32::new(!end).expect("span end below u32::MAX"),
        }
    }

    /// The first byte of the range.
    pub fn start(self) -> u32 {
        self.start
    }

    /// One past the last byte of the range.
    pub fn end(self) -> u32 {
        !self.end_inverted.get()
    }

    /// The 1-based `(line, column)` of the span's start in `source`, the
    /// column counted in characters, or `None` when the span does not start
    /// inside `source` (a synthesized node, or a span from another text) —
    /// the caller then renders the unlocated form rather than a fabricated
    /// position.
    pub fn line_col(self, source: &str) -> Option<(usize, usize)> {
        let start = self.start as usize;
        let head = source.get(..start)?;
        let line = head.matches('\n').count() + 1;
        let line_start = head.rfind('\n').map_or(0, |i| i + 1);
        let column = head[line_start..].chars().count() + 1;
        Some((line, column))
    }
}

/// A span start resolved against its statement text (ADR-0824): what a
/// surface renders, so no surface needs the text itself.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Position {
    /// 1-based line of the span start.
    pub line: usize,
    /// 1-based column of the span start, counted in characters.
    pub column: usize,
    /// Byte offset of the span start in the statement.
    pub offset: usize,
    /// The text of that source line, without its line terminator.
    pub source_line: String,
}

impl Span {
    /// This span's start resolved against `source` (ADR-0824), or `None`
    /// when the span does not start inside `source`.
    pub fn position(self, source: &str) -> Option<Position> {
        let (line, column) = self.line_col(source)?;
        let offset = self.start as usize;
        let line_start = source[..offset].rfind('\n').map_or(0, |i| i + 1);
        let rest = &source[line_start..];
        let line_text = rest.split_once('\n').map_or(rest, |(line, _)| line);
        Some(Position {
            line,
            column,
            offset,
            source_line: line_text.trim_end_matches('\r').to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::Span;

    #[test]
    fn position_resolves_line_column_offset_and_the_source_line() {
        let src = "MATCH (n)\r\nRETURN 1 + 'a'";
        let off = src.find('+').unwrap() as u32;
        let p = Span::new(off, off + 1).position(src).unwrap();
        assert_eq!((p.line, p.column, p.offset), (2, 10, off as usize));
        assert_eq!(p.source_line, "RETURN 1 + 'a'");
        assert_eq!(Span::new(99, 100).position(src), None);
    }

    #[test]
    fn accessors_read_the_range() {
        let s = Span::new(2, 5);
        assert_eq!((s.start(), s.end()), (2, 5));
    }

    #[test]
    #[should_panic(expected = "inverted span")]
    #[cfg(debug_assertions)]
    fn an_inverted_range_is_a_debug_bug() {
        let _ = Span::new(5, 2);
    }

    #[test]
    fn line_col_counts_lines_and_chars() {
        let src = "MATCH (n)\nRETURN é + 1";
        // `+` follows a two-byte `é`: the column counts chars, not bytes.
        let off = src.find('+').unwrap() as u32;
        assert_eq!(Span::new(off, off + 1).line_col(src), Some((2, 10)));
        assert_eq!(Span::new(0, 1).line_col(src), Some((1, 1)));
    }

    #[test]
    fn line_col_refuses_a_span_outside_the_source() {
        assert_eq!(Span::new(99, 100).line_col("RETURN 1"), None);
        // Mid-character start is not a boundary.
        assert_eq!(Span::new(1, 2).line_col("é"), None);
    }
}
