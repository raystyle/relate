//! Line and column arithmetic over a document's text, and the block
//! scalar header the parser and the renderer both read.

pub(crate) fn line_start(text: &str, pos: usize) -> usize {
    text[..pos].rfind('\n').map_or(0, |i| i + 1)
}

/// The end of the line `pos` lies on, past its line break; `pos` itself
/// when it already starts a line.
pub(crate) fn line_end(text: &str, pos: usize) -> usize {
    if pos > 0 && text.as_bytes()[pos - 1] == b'\n' {
        return pos;
    }
    text[pos..].find('\n').map_or(text.len(), |i| pos + i + 1)
}

/// The character column `pos` lies at.
pub(crate) fn column(text: &str, pos: usize) -> usize {
    text[line_start(text, pos)..pos].chars().count()
}

/// The leading spaces of the line `pos` lies on.
pub(crate) fn line_indent(text: &str, pos: usize) -> usize {
    let line = &text[line_start(text, pos)..];
    line.len() - line.trim_start_matches(' ').len()
}

/// The line break text inserted at `end` needs before it: none when `end`
/// starts a line.
pub(crate) fn break_before(text: &str, end: usize) -> &'static str {
    if text[..end].ends_with('\n') {
        ""
    } else {
        "\n"
    }
}

pub(crate) fn fit_line_end(
    source: &str,
    range: std::ops::Range<usize>,
    mut text: String,
) -> String {
    let ends_line = source[range].ends_with('\n');
    if ends_line && !text.ends_with('\n') {
        text.push('\n');
    } else if !ends_line && text.ends_with('\n') {
        text.pop();
    }
    text
}

/// A block scalar header's indicators (`|`, `>-`, `|+2`), without the
/// comment or space after them.
pub(crate) fn block_indicators(header: &str) -> &str {
    let first_line = header.split_once('\n').map_or(header, |(line, _)| line);
    let end = first_line.find([' ', '#']).unwrap_or(first_line.len());
    &first_line[..end]
}
