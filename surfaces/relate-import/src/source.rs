//! Input files: local paths (with `*`/`?` globs in the file name), `http(s)`
//! URLs streamed from the response body, CSV and Parquet row readers behind
//! one [`RowReader`]. The format comes from the extension (Parquet) or the
//! `PAR1` magic of a local file, never a flag.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::csv::{CsvError, CsvReader};
use crate::error::{ImportError, Result};
use crate::header::Cell;
use crate::mapping::Mapping;
use crate::parquet::ParquetRows;
use crate::row::{locate, locate_line, Row};

pub(crate) enum Head<'a> {
    Parquet(Vec<String>),
    Csv(Option<&'a Row>),
}

pub struct Input {
    pub name: String,
    reader: RowReader,
    lookahead: VecDeque<Row>,
    /// A CSV cell equal to this text is a null (`--null`).
    null: Option<String>,
}

enum RowReader {
    Csv(CsvReader<Box<dyn BufRead + Send>>),
    Parquet(ParquetRows),
}

/// The scheme test is case-insensitive (`HTTPS://` is https).
fn scheme_is(spec: &str, scheme: &str) -> bool {
    spec.get(..scheme.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(scheme))
}

fn is_https(spec: &str) -> bool {
    scheme_is(spec, "https://")
}

/// A remote Parquet object is spooled to a temporary file before it is
/// read; past this many bytes the download is refused.
const MAX_REMOTE_PARQUET_BYTES: u64 = 64 << 30;

/// Copy a remote body to `tmp`, refusing more than `cap` bytes.
fn spool_remote(
    body: &mut dyn Read,
    tmp: &mut impl std::io::Write,
    spec: &str,
    cap: u64,
) -> Result<()> {
    let copied = std::io::copy(&mut body.take(cap + 1), tmp)
        .map_err(|e| ImportError::Fatal(format!("{spec}: download failed: {e}")))?;
    if copied > cap {
        return Err(ImportError::Validation {
            location: locate(spec),
            message: format!(
                "the remote Parquet file is larger than {cap} bytes; download it and import the local file"
            ),
        });
    }
    Ok(())
}

pub fn is_url(spec: &str) -> bool {
    scheme_is(spec, "http://") || is_https(spec)
}

/// Expand one `--nodes`/`--relationships` file spec: a URL stays one input;
/// a path with `*` or `?` in its file name expands to its sorted matches.
pub fn expand(spec: &str) -> Result<Vec<String>> {
    if is_url(spec) || !spec.contains(['*', '?']) {
        return Ok(vec![spec.to_string()]);
    }
    let path = Path::new(spec);
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let pattern = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| ImportError::Usage(format!("'{spec}' has no file-name pattern")))?;
    let mut hits: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| ImportError::Usage(format!("cannot list '{}': {e}", dir.display())))?
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(|e| ImportError::Usage(format!("cannot list '{}': {e}", dir.display())))?
        .into_iter()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| glob_match(pattern.as_bytes(), n.as_bytes()))
        })
        .collect();
    hits.sort();
    if hits.is_empty() {
        return Err(ImportError::Usage(format!("'{spec}' matches no file")));
    }
    Ok(hits
        .into_iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect())
}

fn glob_match(pat: &[u8], text: &[u8]) -> bool {
    match (pat.first(), text.first()) {
        (None, None) => true,
        (Some(b'*'), _) => {
            glob_match(&pat[1..], text) || (!text.is_empty() && glob_match(pat, &text[1..]))
        }
        (Some(b'?'), Some(_)) => glob_match(&pat[1..], &text[1..]),
        (Some(p), Some(t)) if p == t => glob_match(&pat[1..], &text[1..]),
        _ => false,
    }
}

pub fn is_parquet_name(spec: &str) -> bool {
    let end = spec.split(['?', '#']).next().unwrap_or(spec);
    end.to_ascii_lowercase().ends_with(".parquet")
}

fn fetch(url: &str) -> Result<Box<dyn Read + Send>> {
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(30)))
            .timeout_recv_response(Some(Duration::from_secs(60)))
            // An https URL stays https: a redirect to plaintext is refused.
            .https_only(is_https(url))
            .http_status_as_error(false)
            .build(),
    );
    let response = agent
        .get(url)
        .call()
        .map_err(|e| ImportError::Fatal(format!("{url}: request failed: {e}")))?;
    let status = response.status();
    if !status.is_success() {
        return Err(ImportError::Validation {
            location: locate(url),
            message: format!(
                "HTTP {}; check the URL is reachable and public",
                status.as_u16()
            ),
        });
    }
    Ok(Box::new(response.into_body().into_reader()))
}

/// Open one concrete input (no glob).
pub fn open(spec: &str, null: Option<&str>) -> Result<Input> {
    let io = |e: std::io::Error| {
        if e.kind() == std::io::ErrorKind::NotFound {
            // a path that does not exist is a mistake in the arguments
            ImportError::Usage(format!("'{spec}' does not exist"))
        } else {
            ImportError::Validation {
                location: locate(spec),
                message: format!("cannot read: {e}"),
            }
        }
    };
    let url = is_url(spec);
    let raw: Box<dyn Read + Send> = if url {
        fetch(spec)?
    } else {
        Box::new(File::open(spec).map_err(io)?)
    };
    let mut buffered = BufReader::with_capacity(1 << 20, raw);
    // One detection rule for paths and URLs: the name, or the PAR1 magic.
    let parquet = is_parquet_name(spec) || buffered.fill_buf().map_err(io)?.starts_with(b"PAR1");
    let reader = if parquet {
        let (file, spool) = if url {
            let mut tmp = tempfile::NamedTempFile::new().map_err(ImportError::fatal)?;
            spool_remote(&mut buffered, &mut tmp, spec, MAX_REMOTE_PARQUET_BYTES)?;
            (tmp.reopen().map_err(ImportError::fatal)?, Some(tmp))
        } else {
            (File::open(spec).map_err(io)?, None)
        };
        RowReader::Parquet(ParquetRows::open(spec, file, spool)?)
    } else {
        let buffered: Box<dyn BufRead + Send> = Box::new(buffered);
        RowReader::Csv(CsvReader::new(buffered).map_err(io)?)
    };
    Ok(Input {
        name: spec.to_string(),
        reader,
        lookahead: VecDeque::new(),
        null: null.map(String::from),
    })
}

impl Input {
    pub(crate) fn peek_head(&mut self) -> Result<Head<'_>> {
        if self.lookahead.is_empty() {
            if let Some(row) = self.read_raw_row()? {
                self.lookahead.push_back(row);
            }
        }
        Ok(match &self.reader {
            RowReader::Parquet(p) => Head::Parquet(p.names()),
            RowReader::Csv(_) => Head::Csv(self.lookahead.front()),
        })
    }

    pub(crate) fn drop_front(&mut self) {
        self.lookahead.pop_front();
    }

    pub(crate) fn sample_lookahead(&mut self, max: usize) -> Result<&[Row]> {
        while self.lookahead.len() < max {
            match self.read_raw_row()? {
                Some(row) => self.lookahead.push_back(row),
                None => break,
            }
        }
        Ok(self.lookahead.make_contiguous())
    }

    /// Present a Parquet file under a mapping's header.
    pub fn apply_mapping(&mut self, mapping: &Mapping) -> Result<()> {
        let at = |message: String| ImportError::Validation {
            location: locate(&self.name),
            message,
        };
        let RowReader::Parquet(p) = &mut self.reader else {
            return Err(at(
                "a mapping file applies to Parquet files only; this file is CSV".into(),
            ));
        };
        p.apply_mapping(mapping).map_err(at)
    }

    pub fn next_row(&mut self) -> Result<Option<Row>> {
        if let Some(row) = self.lookahead.pop_front() {
            return Ok(Some(row));
        }
        self.read_raw_row()
    }

    fn read_raw_row(&mut self) -> Result<Option<Row>> {
        let name = &self.name;
        let null = self.null.as_deref();
        match &mut self.reader {
            RowReader::Csv(r) => match r.next_record() {
                Ok(Some(rec)) => Ok(Some(Row {
                    line: rec.line,
                    cells: rec
                        .fields
                        .into_iter()
                        .map(|f| {
                            if null == Some(f.as_str()) {
                                Cell::Null
                            } else {
                                Cell::Str(f)
                            }
                        })
                        .collect(),
                })),
                Ok(None) => Ok(None),
                Err(CsvError::Io(e)) => {
                    Err(ImportError::Fatal(format!("{name}: read failed: {e}")))
                }
                Err(CsvError::Malformed { line, reason }) => Err(ImportError::Validation {
                    location: locate_line(name, line),
                    message: format!("{reason}; fix the quoting"),
                }),
            },
            RowReader::Parquet(p) => p.next_row(name),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_recognized_whatever_the_scheme_case_and_the_spool_is_capped() {
        assert!(is_url("HTTPS://h/x.csv") && is_url("Http://h/x.csv") && !is_url("htt"));
        assert!(is_https("HTTPS://h/x") && !is_https("http://h/x"));
        let mut sink = Vec::new();
        spool_remote(&mut &b"0123456789"[..], &mut sink, "u", 10).unwrap();
        let err = spool_remote(&mut &b"0123456789a"[..], &mut sink, "u", 10).unwrap_err();
        assert!(matches!(err, ImportError::Validation { .. }), "{err:?}");
    }

    #[test]
    fn glob_expands_sorted_and_urls_pass_through() {
        let dir = tempfile::tempdir().unwrap();
        for n in ["b1.csv", "a1.csv", "a2.txt"] {
            std::fs::write(dir.path().join(n), "x").unwrap();
        }
        let spec = format!("{}/*.csv", dir.path().display());
        let hits = expand(&spec).unwrap();
        assert!(hits[0].ends_with("a1.csv") && hits[1].ends_with("b1.csv") && hits.len() == 2);
        assert!(expand(&format!("{}/*.nope", dir.path().display())).is_err());
        assert_eq!(expand("https://h/x*.csv").unwrap(), ["https://h/x*.csv"]);
    }
}
