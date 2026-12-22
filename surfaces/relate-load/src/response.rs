//! Query API v2 response-body vocabulary (ADR-0158): the size caps, the
//! buffered whole-body parser, the error truncation helper, and the
//! incremental `data.values` row scanner the streaming pull consumes.
//! `http.rs` owns URL validation and the ureq transport; everything that
//! interprets a response body lives here.

use std::io::Read;

use relate_formatter::strip_unsafe_output_chars;
use serde_json::Value as Json;

use crate::LoadError;

mod scanner;
use scanner::RowScanner;

/// Whole-body cap for the buffered path, and the per-phase caps of the
/// streaming scanner (head, single row, trailing metadata).
pub(crate) const MAX_RESPONSE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ERROR_BODY: usize = 4 * 1024;

pub(crate) fn check_response_cap(len: usize, what: &str) -> Result<(), LoadError> {
    if len as u64 > MAX_RESPONSE_BYTES {
        return Err(LoadError::Io(format!(
            "{what} exceeded {MAX_RESPONSE_BYTES} bytes"
        )));
    }
    Ok(())
}

/// Truncate a response excerpt for an error message and strip characters
/// that are unsafe to print (control chars, bidi overrides).
pub(crate) fn truncate_for_error(s: &str) -> String {
    let truncated = if s.len() <= MAX_ERROR_BODY {
        s.to_string()
    } else {
        let mut end = MAX_ERROR_BODY;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}… (truncated)", &s[..end])
    };
    strip_unsafe_output_chars(&truncated)
}

/// Buffered whole-body parse: a 2xx body must be JSON, carry no query
/// errors, and hold a `data.values` array.
pub(crate) fn parse_v2_response(text: &str) -> Result<Json, LoadError> {
    let json: Json = serde_json::from_str(text).map_err(|e| {
        LoadError::Body(format!(
            "non-JSON 2xx response body: {} (parse error: {e})",
            truncate_for_error(text)
        ))
    })?;
    if let Some(errors) = json.get("errors").and_then(|e| e.as_array()) {
        if !errors.is_empty() {
            return Err(LoadError::Body(format!(
                "Neo4j query errors: {}",
                truncate_for_error(&format!("{errors:?}"))
            )));
        }
    }
    let data_values = json.get("data").and_then(|d| d.get("values"));
    if !matches!(data_values, Some(Json::Array(_))) {
        return Err(LoadError::Body(format!(
            "v2 response missing data.values on success: {}",
            truncate_for_error(&json.to_string())
        )));
    }
    Ok(json)
}

/// Feed the body to a [`RowScanner`], handing each completed row to
/// `on_rows`; at EOF, verify the body closed properly and check the bounded
/// trailing metadata for query errors.
#[expect(clippy::large_stack_arrays, reason = "fixed buffer by design")]
pub(crate) fn stream_v2_rows(
    mut reader: impl Read,
    url: &str,
    on_rows: &mut dyn FnMut(&[Json]) -> Result<(), LoadError>,
) -> Result<(), LoadError> {
    let mut scanner = RowScanner::default();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let n = reader
            .read(&mut chunk)
            .map_err(|e| mid_statement_read_error(url, e))?;
        if n == 0 {
            break;
        }
        let rows = scanner.feed(&chunk[..n])?;
        if !rows.is_empty() {
            on_rows(&rows)?;
        }
    }
    scanner.finish(url)
}

/// The error for an io failure while reading the response body from `url`
/// mid-statement.
fn mid_statement_read_error(url: &str, e: std::io::Error) -> LoadError {
    let mut msg = format!("reading response body from {url} failed mid-statement: {e}");
    if matches!(
        e.kind(),
        std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::BrokenPipe
            | std::io::ErrorKind::UnexpectedEof
    ) {
        msg.push_str(
            "; the server closed the response stream — Neo4j closes a response \
             whose client stops reading (measured after up to roughly 400-500 s \
             of read stall, and it can happen much sooner), so a stalled local \
             read loop, for example a long local checkpoint or slow ingest, \
             may be the cause",
        );
    }
    LoadError::Io(msg)
}

#[cfg(test)]
mod tests;
