//! CSV text by byte position (RFC 4180): a byte-order mark, a header
//! record, comma-separated fields, double-quoted fields with `""` for a
//! quote, CRLF or LF record ends. Every record and field keeps its span,
//! so an edit touches only its own bytes.

use std::ops::Range;

use relate_model::folder_codec::CodecError;

#[derive(Debug)]
pub(crate) struct Field {
    /// The field's bytes, quotes included.
    pub span: Range<usize>,
    pub quoted: bool,
    pub value: String,
}

#[derive(Debug)]
pub(crate) struct Record {
    /// The record's bytes, without its line end.
    pub span: Range<usize>,
    /// Where the next record starts: after the line end, or the text's end.
    pub next: usize,
    pub fields: Vec<Field>,
}

#[derive(Debug)]
pub(crate) enum Csv {
    Empty,
    Table {
        header: Record,
        records: Vec<Record>,
    },
}

/// `path:line` of the byte at `pos` in `text`, lines counted from 1.
pub(crate) fn locate(path: &str, text: &str, pos: usize) -> String {
    let line = text[..pos].bytes().filter(|&b| b == b'\n').count() + 1;
    format!("{path}:{line}")
}

pub(crate) fn scan(path: &str, text: &str) -> Result<Csv, CodecError> {
    let bytes = text.as_bytes();
    let mut pos = if text.starts_with('\u{feff}') { 3 } else { 0 };
    let mut records = Vec::new();
    while pos < bytes.len() {
        let record = record(path, text, pos)?;
        pos = record.next;
        if !record.span.is_empty() {
            records.push(record);
        }
    }
    let mut records = records.into_iter();
    let Some(header) = records.next() else {
        return Ok(Csv::Empty);
    };
    let records: Vec<Record> = records.collect();
    for record in &records {
        if record.fields.len() != header.fields.len() {
            return Err(CodecError::malformed(format!(
                "{}: the record has {} fields, the header {}",
                locate(path, text, record.span.start),
                record.fields.len(),
                header.fields.len()
            )));
        }
    }
    Ok(Csv::Table { header, records })
}

fn record(path: &str, text: &str, start: usize) -> Result<Record, CodecError> {
    let bytes = text.as_bytes();
    let malformed = |at: usize, detail: &str| {
        CodecError::malformed(format!("{}: {detail}", locate(path, text, at)))
    };
    let mut fields = Vec::new();
    let mut pos = start;
    loop {
        let field_start = pos;
        let field = if bytes.get(pos) == Some(&b'"') {
            let mut value = String::new();
            let mut run = pos + 1;
            pos += 1;
            loop {
                match bytes.get(pos) {
                    None => return Err(malformed(field_start, "a quoted field is never closed")),
                    Some(b'"') if bytes.get(pos + 1) == Some(&b'"') => {
                        value.push_str(&text[run..=pos]);
                        pos += 2;
                        run = pos;
                    }
                    Some(b'"') => {
                        value.push_str(&text[run..pos]);
                        pos += 1;
                        break;
                    }
                    Some(_) => pos += 1,
                }
            }
            if !matches!(bytes.get(pos), None | Some(b',' | b'\r' | b'\n')) {
                return Err(malformed(pos, "text follows a closing quote"));
            }
            Field {
                span: field_start..pos,
                quoted: true,
                value,
            }
        } else {
            while !matches!(bytes.get(pos), None | Some(b',' | b'\r' | b'\n')) {
                if bytes[pos] == b'"' {
                    return Err(malformed(pos, "an unquoted field holds a quote"));
                }
                pos += 1;
            }
            Field {
                span: field_start..pos,
                quoted: false,
                value: text[field_start..pos].to_string(),
            }
        };
        fields.push(field);
        let next = match bytes.get(pos) {
            Some(b',') => {
                pos += 1;
                continue;
            }
            Some(b'\r') if bytes.get(pos + 1) == Some(&b'\n') => pos + 2,
            Some(b'\r' | b'\n') => pos + 1,
            _ => pos,
        };
        return Ok(Record {
            span: start..pos,
            next,
            fields,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_transitions_between_empty_header_only_and_populated_tables() {
        assert!(matches!(scan("e.csv", "").unwrap(), Csv::Empty));
        assert!(matches!(scan("e.csv", "\u{feff}").unwrap(), Csv::Empty));
        assert!(matches!(scan("e.csv", "\r\n\n").unwrap(), Csv::Empty));

        let Csv::Table { header, records } = scan("h.csv", "id,name\n").unwrap() else {
            panic!("expected table");
        };
        assert_eq!(header.fields.len(), 2);
        assert!(records.is_empty());

        let Csv::Table { header, records } = scan("t.csv", "id,name\n1,Ada\n").unwrap() else {
            panic!("expected table");
        };
        assert_eq!(header.fields.len(), 2);
        assert_eq!(records.len(), 1);

        assert!(scan("bad.csv", "id,name\n1\n").is_err());
    }
}
