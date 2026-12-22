//! A streaming RFC 4180 reader: quoted fields, embedded newlines, doubled
//! quotes, CRLF, a leading BOM, and a sniffed delimiter. One record is held
//! at a time, so memory is independent of row count (ADR-0555).

use std::io::{self, BufRead};

use relate_core::UTF8_BOM;

const CANDIDATES: [u8; 4] = *b",|\t;";
const QUOTE: u8 = b'"';

pub struct CsvReader<R: BufRead> {
    reader: R,
    delimiter: u8,
    line: u64,
    raw: Vec<u8>,
}

/// One logical record: its first physical line number and its fields.
pub struct Record {
    pub line: u64,
    pub fields: Vec<String>,
}

#[derive(Debug)]
pub enum CsvError {
    Io(io::Error),
    /// A record that is not valid UTF-8 or leaves a quote open at the end.
    Malformed {
        line: u64,
        reason: &'static str,
    },
}

impl<R: BufRead> CsvReader<R> {
    /// Sniff the delimiter from the first buffered bytes (the header line's
    /// unquoted candidate counts) and strip a BOM.
    pub fn new(mut reader: R) -> io::Result<Self> {
        let head = reader.fill_buf()?;
        let (head, bom_len) = head
            .strip_prefix(UTF8_BOM)
            .map_or((head, 0), |rest| (rest, UTF8_BOM.len()));
        let end = head.iter().position(|b| *b == b'\n').unwrap_or(head.len());
        let first_line = head[..end].to_vec();
        let delimiter = sniff(&first_line);
        reader.consume(bom_len);
        Ok(Self {
            reader,
            delimiter,
            line: 0,
            raw: Vec::new(),
        })
    }

    /// The next record, or `None` at end of input. Blank lines are skipped.
    pub fn next_record(&mut self) -> Result<Option<Record>, CsvError> {
        loop {
            self.raw.clear();
            let start = self.line + 1;
            if self.read_line()? == 0 {
                return Ok(None);
            }
            while quotes_open(&self.raw) {
                if self.read_line()? == 0 {
                    return Err(CsvError::Malformed {
                        line: start,
                        reason: "a quoted field is never closed",
                    });
                }
            }
            while matches!(self.raw.last(), Some(b'\n' | b'\r')) {
                self.raw.pop();
            }
            if self.raw.is_empty() {
                continue;
            }
            let fields =
                split(&self.raw, self.delimiter).map_err(|reason| CsvError::Malformed {
                    line: start,
                    reason,
                })?;
            return Ok(Some(Record {
                line: start,
                fields,
            }));
        }
    }

    fn read_line(&mut self) -> Result<usize, CsvError> {
        let n = self
            .reader
            .read_until(b'\n', &mut self.raw)
            .map_err(CsvError::Io)?;
        if n > 0 {
            self.line += 1;
        }
        Ok(n)
    }
}

fn sniff(line: &[u8]) -> u8 {
    let mut best = (b',', 0usize);
    for candidate in CANDIDATES {
        let mut in_quotes = false;
        let mut count = 0;
        for b in line {
            if *b == QUOTE {
                in_quotes = !in_quotes;
            } else if *b == candidate && !in_quotes {
                count += 1;
            }
        }
        if count > best.1 {
            best = (candidate, count);
        }
    }
    best.0
}

fn quotes_open(raw: &[u8]) -> bool {
    raw.iter().filter(|b| **b == QUOTE).count() % 2 == 1
}

fn split(raw: &[u8], delimiter: u8) -> Result<Vec<String>, &'static str> {
    let mut fields = Vec::new();
    let mut field = Vec::new();
    let mut in_quotes = false;
    let mut i = 0;
    while i < raw.len() {
        let b = raw[i];
        if in_quotes {
            if b == QUOTE {
                if raw.get(i + 1) == Some(&QUOTE) {
                    field.push(QUOTE);
                    i += 1;
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(b);
            }
        } else if b == QUOTE {
            in_quotes = true;
        } else if b == delimiter {
            fields.push(take(&mut field)?);
        } else {
            field.push(b);
        }
        i += 1;
    }
    fields.push(take(&mut field)?);
    Ok(fields)
}

fn take(field: &mut Vec<u8>) -> Result<String, &'static str> {
    String::from_utf8(std::mem::take(field)).map_err(|_| "the record is not valid UTF-8")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_all(text: &str) -> Vec<Vec<String>> {
        let mut r = CsvReader::new(text.as_bytes()).unwrap();
        let mut out = Vec::new();
        while let Some(rec) = r.next_record().unwrap() {
            out.push(rec.fields);
        }
        out
    }

    #[test]
    fn sniffs_pipe_tab_and_comma() {
        assert_eq!(read_all("a|b\n1|2\n"), [["a", "b"], ["1", "2"]]);
        assert_eq!(read_all("0\t1\n2\t3\n"), [["0", "1"], ["2", "3"]]);
        assert_eq!(read_all("a,b\n1,2\n"), [["a", "b"], ["1", "2"]]);
    }

    #[test]
    fn quotes_newlines_and_doubled_quotes() {
        let rows = read_all("a,b\r\n\"x,\"\"y\"\"\",\"l1\nl2\"\r\n");
        assert_eq!(rows[1], ["x,\"y\"", "l1\nl2"]);
    }

    #[test]
    fn bom_blank_lines_and_line_numbers() {
        let mut r = CsvReader::new("\u{feff}a\n\n1\n".as_bytes()).unwrap();
        assert_eq!(r.next_record().unwrap().unwrap().fields, ["a"]);
        let rec = r.next_record().unwrap().unwrap();
        assert_eq!((rec.line, rec.fields), (3, vec!["1".to_string()]));
    }

    #[test]
    fn an_unclosed_quote_names_its_line() {
        let mut r = CsvReader::new("a\n\"oops\n".as_bytes()).unwrap();
        r.next_record().unwrap();
        assert!(matches!(
            r.next_record(),
            Err(CsvError::Malformed { line: 2, .. })
        ));
    }
}
