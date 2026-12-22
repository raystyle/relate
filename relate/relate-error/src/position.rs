//! The renderer of a located error's [`Position`] (ADR-0824): the Neo4j
//! `(line L, column C (offset: O))` suffix and the excerpt-and-caret echo,
//! derived from the position alone so no surface needs the statement text.

use relate_core::{is_unsafe_output_char, Position};

/// Characters of the source line kept before the caret column when a line is
/// longer than [`WINDOW`] (a pathological one-line statement).
const LEAD: usize = 60;
/// The most characters of a source line an echo carries.
const WINDOW: usize = 160;

/// The Neo4j position suffix: `(line L, column C (offset: O))`.
pub fn position_suffix(position: &Position) -> String {
    format!(
        "(line {}, column {} (offset: {}))",
        position.line, position.column, position.offset
    )
}

/// The echoed source line and the column of the caret under it: sanitized
/// (ADR-0260), windowed around the column, the caret rebuilt from the column
/// and never trusted verbatim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PositionEcho {
    /// The echoed source text, one line, safe to print.
    pub source: String,
    /// 1-based character column of the caret within `source`.
    pub column: usize,
}

impl PositionEcho {
    /// The two lines under a headline: the indented source and the caret
    /// aligned under it.
    pub fn lines(&self) -> [String; 2] {
        [
            format!("  {}", self.source),
            format!("  {}^", " ".repeat(self.column.saturating_sub(1))),
        ]
    }
}

/// `source` with its unsafe characters removed (ADR-0260), and the 1-based
/// character `column` moved left by the number removed before it, so a caret
/// still lines up under the same character of the sanitized text. The one
/// sanitize-and-shift policy: the CLI's syntax-error excerpt calls it too.
pub fn sanitize_with_column(source: &str, column: usize) -> (String, usize) {
    let mut clean = String::with_capacity(source.len());
    let mut removed_before = 0;
    for (i, c) in source.chars().enumerate() {
        if is_unsafe_output_char(c) {
            if i + 1 < column {
                removed_before += 1;
            }
        } else {
            clean.push(c);
        }
    }
    (clean, column.saturating_sub(removed_before).max(1))
}

/// The echo of `position`: its source line sanitized, windowed to
/// [`WINDOW`] characters around the column, and the column moved to match.
pub fn position_echo(position: &Position) -> PositionEcho {
    let (clean, column) = sanitize_with_column(&position.source_line, position.column);
    let kept: Vec<char> = clean.chars().collect();
    let (from, to) = if kept.len() > WINDOW {
        let from = (column - 1).saturating_sub(LEAD).min(kept.len() - WINDOW);
        (from, from + WINDOW)
    } else {
        (0, kept.len())
    };
    // A caret past the end of the line (a span at end of input) still
    // renders: it sits one past the last character.
    let column = (column - from).min(to - from + 1);
    PositionEcho {
        source: kept[from..to].iter().collect(),
        column,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use relate_core::Span;

    fn at(src: &str, needle: &str) -> Position {
        let off = src.find(needle).unwrap() as u32;
        Span::new(off, off + needle.len() as u32)
            .position(src)
            .unwrap()
    }

    #[test]
    fn the_suffix_is_the_neo4j_form() {
        let p = at("MATCH (n)\nRETURN 1 + 'a'", "+");
        assert_eq!(position_suffix(&p), "(line 2, column 10 (offset: 19))");
    }

    #[test]
    fn the_caret_sits_under_the_span_start() {
        let p = at("RETURN 1 + 'a'", "+");
        let [src, caret] = position_echo(&p).lines();
        assert_eq!(src, "  RETURN 1 + 'a'");
        assert_eq!(caret, "           ^");
    }

    #[test]
    fn unsafe_characters_are_dropped_and_the_caret_follows() {
        let p = at("RETURN \u{1b}[31m 1 + 2", "+");
        let echo = position_echo(&p);
        assert!(!echo.source.contains('\u{1b}'));
        let under: String = echo.source.chars().skip(echo.column - 1).take(1).collect();
        assert_eq!(under, "+");
    }

    #[test]
    fn a_long_line_is_windowed_around_the_column() {
        let src = format!("RETURN {} + 1", "1 + ".repeat(200));
        let p = at(&src, "+ 1");
        let echo = position_echo(&p);
        assert!(echo.source.chars().count() <= WINDOW);
        let under: String = echo.source.chars().skip(echo.column - 1).take(3).collect();
        assert_eq!(under, "+ 1");
    }
}
