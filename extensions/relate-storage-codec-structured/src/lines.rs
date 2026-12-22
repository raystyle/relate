//! Line text as rows: every line the template unifies with is a row,
//! unless it is blank or the `skip` pattern matches it. Every other line
//! is no row and stays as it is.

use std::ops::Range;

use relate_core::glob::TextGlob;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Piece<H> {
    Text(String),
    Hole(H),
}

/// A line template: literal text and placeholders, each named as written
/// (`H = String`) or, compiled, by the column it reads.
pub(crate) type Template<H = String> = Vec<Piece<H>>;

pub(crate) fn parse_template(text: &str) -> Result<Template, String> {
    let mut pieces = Vec::new();
    let mut literal = String::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix("{{") {
            literal.push('{');
            rest = after;
        } else if let Some(after) = rest.strip_prefix("}}") {
            literal.push('}');
            rest = after;
        } else if c == '{' {
            let end = rest
                .find('}')
                .ok_or_else(|| format!("'{text}' has an unclosed placeholder"))?;
            let name = &rest[1..end];
            if name.is_empty() || name.contains('{') {
                return Err(format!("'{text}' has an invalid placeholder '{{{name}}}'"));
            }
            if !literal.is_empty() {
                pieces.push(Piece::Text(std::mem::take(&mut literal)));
            }
            pieces.push(Piece::Hole(name.to_string()));
            rest = &rest[end + 1..];
        } else if c == '}' {
            return Err(format!("'{text}' has an unmatched '}}'"));
        } else {
            literal.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    if !literal.is_empty() {
        pieces.push(Piece::Text(literal));
    }
    Ok(pieces)
}

pub(crate) fn holes<H>(template: &Template<H>) -> impl Iterator<Item = &H> {
    template.iter().filter_map(|piece| match piece {
        Piece::Hole(hole) => Some(hole),
        Piece::Text(_) => None,
    })
}

pub(crate) fn invertible<H>(template: &Template<H>) -> bool {
    template
        .windows(2)
        .all(|w| !matches!(w, [Piece::Hole(_), Piece::Hole(_)]))
}

/// The byte ranges of `text` each hole takes to render `template` as
/// `text`: each hole the shortest run up to the literal after it, the
/// last one the rest up to its literal suffix.
pub(crate) fn unify<H>(template: &Template<H>, text: &str) -> Option<Vec<Range<usize>>> {
    let last_hole = template.iter().rposition(|p| matches!(p, Piece::Hole(_)));
    let mut ranges = Vec::new();
    let mut at = 0;
    for (i, piece) in template.iter().enumerate() {
        let next = match template.get(i + 1) {
            Some(Piece::Text(t)) => Some(t.as_str()),
            _ => None,
        };
        match piece {
            Piece::Text(t) => {
                if !text[at..].starts_with(t.as_str()) {
                    return None;
                }
                at += t.len();
            }
            Piece::Hole(_) if Some(i) == last_hole => {
                let value = text[at..].strip_suffix(next.unwrap_or(""))?;
                ranges.push(at..at + value.len());
                return Some(ranges);
            }
            Piece::Hole(_) => {
                let run = match next {
                    Some(t) => text[at..].find(t)?,
                    None => 0,
                };
                ranges.push(at..at + run);
                at += run;
            }
        }
    }
    (at == text.len()).then_some(ranges)
}

pub(crate) struct Line {
    /// The line's bytes, without its line end.
    pub span: Range<usize>,
    /// The bytes each template placeholder takes, in template order.
    pub holes: Vec<Range<usize>>,
}

pub(crate) fn scan<H>(text: &str, template: &Template<H>, skip: Option<&TextGlob>) -> Vec<Line> {
    let mut out = Vec::new();
    let mut start = 0;
    for raw in text.split_inclusive('\n') {
        let line = raw.strip_suffix('\n').unwrap_or(raw);
        let line = line.strip_suffix('\r').unwrap_or(line);
        let row = !line.is_empty() && !skip.is_some_and(|skip| skip.matches(line));
        if let Some(holes) = row.then(|| unify(template, line)).flatten() {
            out.push(Line {
                span: start..start + line.len(),
                holes: holes
                    .into_iter()
                    .map(|hole| start + hole.start..start + hole.end)
                    .collect(),
            });
        }
        start += raw.len();
    }
    out
}
