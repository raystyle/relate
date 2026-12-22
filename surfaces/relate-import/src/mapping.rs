//! The Parquet column mapping of a `--nodes`/`--relationships` group: which
//! Parquet column feeds each header cell (ADR-0724). A mapping is one list of
//! `(header cell, source column)` entries, written inline
//! (`{header=COLUMN; ...}`) or as a two-row file listed before the Parquet
//! files; this module owns both spellings and the choice between them.

use crate::header::parse_column;

/// One mapped column: the import-header cell it becomes and the Parquet
/// column it reads.
#[derive(Debug, Clone)]
pub struct MapEntry {
    pub header: String,
    pub source: String,
}

/// A name-mapping header (neo4j-admin's Parquet extension): the column
/// vocabulary of an import header, then the Parquet column each reads. Built
/// only through [`Mapping::new`], which owns the invariants.
#[derive(Debug, Clone)]
pub struct Mapping {
    entries: Vec<MapEntry>,
}

impl Mapping {
    /// At least one entry; every source column named; every header cell a
    /// valid header spelling.
    pub fn new(entries: Vec<MapEntry>) -> std::result::Result<Self, String> {
        if entries.is_empty() {
            return Err("the mapping names no column".into());
        }
        if let Some(i) = entries.iter().position(|e| e.source.is_empty()) {
            return Err(format!(
                "the mapping's column row is empty at field {}; name the Parquet column",
                i + 1
            ));
        }
        for entry in &entries {
            parse_column(&entry.header)?;
        }
        Ok(Self { entries })
    }

    pub fn entries(&self) -> &[MapEntry] {
        &self.entries
    }
}

/// Split `text` at `sep` outside double quotes (a `""` inside quotes is a
/// literal quote and toggles twice, so it needs no special case).
fn split_top(text: &str, sep: char) -> Vec<&str> {
    let (mut parts, mut start, mut quoted) = (Vec::new(), 0, false);
    for (i, c) in text.char_indices() {
        if c == '"' {
            quoted = !quoted;
        } else if c == sep && !quoted {
            parts.push(&text[start..i]);
            start = i + c.len_utf8();
        }
    }
    parts.push(&text[start..]);
    parts
}

/// One name, bare or `"quoted"` (`""` = a literal quote).
fn unquote(raw: &str) -> std::result::Result<String, String> {
    let raw = raw.trim();
    match raw.strip_prefix('"') {
        Some(rest) => rest
            .strip_suffix('"')
            .map(|inner| inner.replace("\"\"", "\""))
            .ok_or_else(|| format!("'{raw}' has an unclosed quote")),
        None if raw.contains('"') => Err(format!("'{raw}': quote the whole name")),
        None => Ok(raw.to_string()),
    }
}

/// If `files` opens with an inline mapping `{entry;entry;...}`, parse it and
/// return it with the rest of the spec. An entry is `header=SOURCE`; a bare
/// `header` reads the Parquet column of the same property name. Either side
/// may be `"double-quoted"` to hold spaces, `;`, `,`, `=` or `}`.
pub fn split_inline_mapping(files: &str) -> std::result::Result<Option<(Mapping, &str)>, String> {
    let Some(body) = files.strip_prefix('{') else {
        return Ok(None);
    };
    let parts = split_top(body, '}');
    if parts.len() < 2 {
        return Err("the mapping is missing its closing '}' (or a quote is unclosed)".into());
    }
    let close = parts[0].len();

    let mut entries = Vec::new();
    for entry in split_top(&body[..close], ';')
        .into_iter()
        .map(str::trim)
        .filter(|e| !e.is_empty())
    {
        let sides = split_top(entry, '=');
        if sides.len() > 2 {
            return Err(format!(
                "'{entry}' has more than one '='; quote a name that contains one"
            ));
        }
        let field = unquote(sides[0])?;
        let column = parse_column(&field)?;
        let from = match sides.get(1).map(|s| unquote(s)).transpose()? {
            Some(from) if !from.is_empty() => from,
            _ => match column.property_name() {
                Some(name) => name.to_string(),
                None => {
                    return Err(format!(
                        "'{entry}' has no property name to read the Parquet column from; write '{entry}=COLUMN'"
                    ))
                }
            },
        };
        entries.push(MapEntry {
            header: field,
            source: from,
        });
    }
    let rest = body[close + 1..].trim_start();
    let files = match rest.strip_prefix(',') {
        Some(files) => files,
        None if rest.is_empty() => rest,
        None => {
            return Err(format!(
                "expected ',' after the mapping's '}}', found '{rest}'"
            ))
        }
    };
    Ok(Some((Mapping::new(entries)?, files)))
}
