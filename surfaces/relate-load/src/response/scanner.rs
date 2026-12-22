use serde_json::Value as Json;

use super::{check_response_cap, parse_v2_response, truncate_for_error};
use crate::LoadError;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum StrScan {
    #[default]
    Outside,
    InString,
    Escaped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Structural(u8),
    Open,
    Content,
    Close,
}

impl StrScan {
    fn step(&mut self, b: u8) -> Step {
        match self {
            StrScan::Outside => {
                if b == b'"' {
                    *self = StrScan::InString;
                    Step::Open
                } else {
                    Step::Structural(b)
                }
            }
            StrScan::InString => match b {
                b'\\' => {
                    *self = StrScan::Escaped;
                    Step::Content
                }
                b'"' => {
                    *self = StrScan::Outside;
                    Step::Close
                }
                _ => Step::Content,
            },
            StrScan::Escaped => {
                *self = StrScan::InString;
                Step::Content
            }
        }
    }
}

enum HeadStep {
    Stay,
    EnterRows,
}

enum RowStep {
    Continue,
    Row(Json),
    EnterTail(u8),
}

#[derive(Default)]
enum ValuesExpectation {
    #[default]
    Scanning,
    AfterValuesKey,
}

#[derive(Default)]
struct HeadScan {
    scan: StrScan,
    token: Vec<u8>,
    expectation: ValuesExpectation,
}

impl HeadScan {
    fn feed(&mut self, head: &mut Vec<u8>, b: u8) -> Result<HeadStep, LoadError> {
        head.push(b);
        check_response_cap(head.len(), "response body")?;
        match self.scan.step(b) {
            Step::Open => {
                self.token.clear();
                self.expectation = ValuesExpectation::Scanning;
            }
            Step::Content => self.token.push(b),
            Step::Close => {
                self.expectation = if self.token.as_slice() == b"values" {
                    ValuesExpectation::AfterValuesKey
                } else {
                    ValuesExpectation::Scanning
                };
                self.token.clear();
            }
            Step::Structural(b'[')
                if matches!(self.expectation, ValuesExpectation::AfterValuesKey) =>
            {
                return Ok(HeadStep::EnterRows);
            }
            Step::Structural(b) if !(b.is_ascii_whitespace() || b == b':' || b == b',') => {
                self.expectation = ValuesExpectation::Scanning;
            }
            Step::Structural(_) => {}
        }
        Ok(HeadStep::Stay)
    }
}

#[derive(Default)]
struct RowScan {
    scan: StrScan,
    depth: usize,
    row: Vec<u8>,
}

impl RowScan {
    fn push_byte(&mut self, b: u8) -> Result<(), LoadError> {
        self.row.push(b);
        check_response_cap(self.row.len(), "response body row")
    }

    fn feed(&mut self, b: u8) -> Result<RowStep, LoadError> {
        match self.scan.step(b) {
            Step::Structural(b'[' | b'{') => {
                if self.depth == 0 {
                    self.row.clear();
                }
                self.push_byte(b)?;
                self.depth += 1;
                Ok(RowStep::Continue)
            }
            Step::Structural(b']' | b'}') => match self.depth {
                0 => Ok(RowStep::EnterTail(b)),
                1 => {
                    self.push_byte(b)?;
                    self.depth = 0;
                    let text = std::str::from_utf8(&self.row).map_err(|e| {
                        LoadError::Body(format!("non-UTF-8 row in response body: {e}"))
                    })?;
                    let parsed: Vec<Json> = serde_json::from_str(text).map_err(|e| {
                        LoadError::Body(format!(
                            "unparseable row in response body: {e}: {}",
                            truncate_for_error(text)
                        ))
                    })?;
                    self.row.clear();
                    Ok(RowStep::Row(Json::Array(parsed)))
                }
                _ => {
                    self.push_byte(b)?;
                    self.depth -= 1;
                    Ok(RowStep::Continue)
                }
            },
            _ => {
                if self.depth > 0 {
                    self.push_byte(b)?;
                }
                Ok(RowStep::Continue)
            }
        }
    }
}

struct TailScan {
    tail: Vec<u8>,
}

impl TailScan {
    fn from_closing_byte(b: u8) -> Self {
        Self { tail: vec![b] }
    }

    fn feed(&mut self, bytes: &[u8]) -> Result<(), LoadError> {
        self.tail.extend_from_slice(bytes);
        check_response_cap(self.tail.len(), "response body trailing metadata")
    }
}

enum ScannerPhase {
    Head(HeadScan),
    Rows(RowScan),
    Tail(TailScan),
}

impl Default for ScannerPhase {
    fn default() -> Self {
        ScannerPhase::Head(HeadScan::default())
    }
}

/// Incremental byte-level scanner over a Query API v2 `data.values` body (ADR-0158).
#[derive(Default)]
pub(super) struct RowScanner {
    head: Vec<u8>,
    phase: ScannerPhase,
}

impl RowScanner {
    pub(super) fn feed(&mut self, bytes: &[u8]) -> Result<Vec<Json>, LoadError> {
        let mut rows = Vec::new();
        for (i, &b) in bytes.iter().enumerate() {
            match &mut self.phase {
                ScannerPhase::Head(head_scan) => {
                    if matches!(head_scan.feed(&mut self.head, b)?, HeadStep::EnterRows) {
                        self.phase = ScannerPhase::Rows(RowScan::default());
                    }
                }
                ScannerPhase::Rows(row_scan) => match row_scan.feed(b)? {
                    RowStep::Continue => {}
                    RowStep::Row(parsed) => rows.push(parsed),
                    RowStep::EnterTail(closing) => {
                        self.phase = ScannerPhase::Tail(TailScan::from_closing_byte(closing));
                    }
                },
                ScannerPhase::Tail(tail_scan) => {
                    tail_scan.feed(&bytes[i..])?;
                    break;
                }
            }
        }
        Ok(rows)
    }

    pub(super) fn finish(self, url: &str) -> Result<(), LoadError> {
        match self.phase {
            ScannerPhase::Head(head_scan) => {
                if head_scan.scan != StrScan::Outside {
                    return Err(LoadError::Body(format!(
                        "truncated Query API v2 response body from {url}"
                    )));
                }
                let text = std::str::from_utf8(&self.head).map_err(|e| {
                    LoadError::Body(format!("non-UTF-8 response body metadata: {e}"))
                })?;
                parse_v2_response(text)?;
                Err(LoadError::Body(format!(
                    "v2 response missing data.values from {url}"
                )))
            }
            ScannerPhase::Rows(_) => Err(LoadError::Body(format!(
                "truncated Query API v2 response body from {url}"
            ))),
            ScannerPhase::Tail(tail_scan) => {
                let mut body = Vec::with_capacity(self.head.len() + tail_scan.tail.len());
                body.extend_from_slice(&self.head);
                body.extend_from_slice(&tail_scan.tail);
                let text = std::str::from_utf8(&body).map_err(|e| {
                    LoadError::Body(format!("non-UTF-8 response body metadata: {e}"))
                })?;
                parse_v2_response(text).map(|_| ())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::response::MAX_RESPONSE_BYTES;

    fn scan(body: &str, chunk: usize) -> Result<Vec<Json>, String> {
        let mut scanner = RowScanner::default();
        let mut rows = Vec::new();
        for piece in body.as_bytes().chunks(chunk.max(1)) {
            rows.extend(scanner.feed(piece).map_err(|e| e.to_string())?);
        }
        scanner.finish("test").map_err(|e| e.to_string())?;
        Ok(rows)
    }

    #[test]
    fn rows_survive_arbitrary_chunk_boundaries() {
        let body = r#"{"data":{"fields":["e"],"values":[[{"a":1}],[{"b":"va[l]ue\"s"}],[1,2,3]]},"errors":[]}"#;
        for chunk in [1usize, 2, 3, 7, 64, 1024] {
            let rows = scan(body, chunk).unwrap();
            assert_eq!(rows.len(), 3, "chunk {chunk}: {rows:?}");
            assert_eq!(rows[0][0]["a"], serde_json::json!(1));
            assert_eq!(rows[1][0]["b"], serde_json::json!("va[l]ue\"s"));
            assert_eq!(rows[2][2], serde_json::json!(3));
        }
    }

    #[test]
    fn row_content_cannot_fake_the_values_key() {
        let body =
            r#"{"data":{"fields":["e"],"values":[[{"s":"fake \"values\":[ text"}]]},"errors":[]}"#;
        let rows = scan(body, 3).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][0]["s"], serde_json::json!("fake \"values\":[ text"));
    }

    #[test]
    fn truncated_body_is_an_error() {
        let err = scan(r#"{"data":{"values":[[{"a":1"#, 64).unwrap_err();
        assert!(err.contains("truncated"), "{err}");
        let err = scan(r#"{"data":{"values":[["x","y"]"#, 64).unwrap_err();
        assert!(err.contains("truncated"), "{err}");
    }

    #[test]
    fn a_body_without_values_is_a_query_error_response() {
        let err = scan(r#"{"errors":[{"message":"boom"}]}"#, 64).unwrap_err();
        assert!(err.contains("boom"), "{err}");
    }

    #[test]
    fn trailing_errors_after_rows_fail_the_query() {
        let body =
            r#"{"data":{"fields":["e"],"values":[["x"]]},"errors":[{"message":"late boom"}]}"#;
        let err = scan(body, 64).unwrap_err();
        assert!(err.contains("late boom"), "{err}");
        for chunk in [1usize, 5, 64] {
            let err = scan(body, chunk).unwrap_err();
            assert!(err.contains("late boom"), "chunk {chunk}: {err}");
        }
    }

    #[test]
    fn unparseable_row_is_an_error_not_a_silent_drop() {
        let err = scan(r#"{"data":{"values":[[not-json]]},"errors":[]}"#, 64).unwrap_err();
        assert!(err.contains("unparseable"), "{err}");
    }

    #[test]
    fn an_object_row_is_rejected() {
        let err = scan(r#"{"data":{"values":[{"a":1}],"errors":[]}}"#, 64).unwrap_err();
        assert!(err.contains("unparseable"), "{err}");
    }

    #[test]
    fn non_utf8_tail_metadata_is_an_error() {
        let mut body = br#"{"data":{"values":[["x"]]},"errors":["#.to_vec();
        body.push(0xff);
        body.extend_from_slice(b"]}");
        let mut scanner = RowScanner::default();
        let rows = scanner.feed(&body).map_err(|e| e.to_string()).unwrap();
        assert_eq!(rows.len(), 1);
        let err = scanner
            .finish("test")
            .map_err(|e| e.to_string())
            .unwrap_err();
        assert!(err.contains("non-UTF-8"), "{err}");
    }

    #[test]
    fn an_oversized_row_is_an_error_not_an_unbounded_buffer() {
        let big = "x".repeat(MAX_RESPONSE_BYTES as usize + 1);
        let body = format!(r#"{{"data":{{"values":[["{big}"]]],"errors":[]}}"#);
        let err = scan(&body, 64 * 1024).unwrap_err();
        assert!(err.contains("row exceeded"), "{err}");
    }

    #[test]
    fn str_scan_transitions_across_quotes_and_escapes() {
        let mut scan = StrScan::default();
        assert_eq!(scan, StrScan::Outside);
        assert_eq!(scan.step(b'['), Step::Structural(b'['));
        assert_eq!(scan, StrScan::Outside);

        assert_eq!(scan.step(b'"'), Step::Open);
        assert_eq!(scan, StrScan::InString);
        assert_eq!(scan.step(b'a'), Step::Content);
        assert_eq!(scan, StrScan::InString);

        assert_eq!(scan.step(b'\\'), Step::Content);
        assert_eq!(scan, StrScan::Escaped);
        assert_eq!(scan.step(b'"'), Step::Content);
        assert_eq!(scan, StrScan::InString);

        assert_eq!(scan.step(b'\\'), Step::Content);
        assert_eq!(scan, StrScan::Escaped);
        assert_eq!(scan.step(b'\\'), Step::Content);
        assert_eq!(scan, StrScan::InString);

        assert_eq!(scan.step(b'"'), Step::Close);
        assert_eq!(scan, StrScan::Outside);
        assert_eq!(scan.step(b']'), Step::Structural(b']'));
        assert_eq!(scan, StrScan::Outside);
    }

    #[test]
    fn row_scanner_transitions_head_rows_tail_and_resets_depth() {
        let mut scanner = RowScanner::default();
        assert!(matches!(scanner.phase, ScannerPhase::Head(_)));

        assert!(scanner
            .feed(br#"{"data":{"fields":["a"],"#)
            .unwrap()
            .is_empty());
        assert!(matches!(scanner.phase, ScannerPhase::Head(_)));

        assert!(scanner.feed(br#""values": ["#).unwrap().is_empty());
        assert!(matches!(
            scanner.phase,
            ScannerPhase::Rows(RowScan {
                scan: StrScan::Outside,
                depth: 0,
                ..
            })
        ));

        let rows = scanner.feed(br#"[1,{"k":[2]}]"#).unwrap();
        assert_eq!(rows, vec![serde_json::json!([1, {"k": [2]}])]);
        assert!(matches!(
            scanner.phase,
            ScannerPhase::Rows(RowScan {
                scan: StrScan::Outside,
                depth: 0,
                ..
            })
        ));

        assert!(scanner.feed(br#"]},"errors":[]}"#).unwrap().is_empty());
        assert!(matches!(scanner.phase, ScannerPhase::Tail(_)));
        scanner.finish("test").unwrap();
    }

    #[test]
    fn row_scanner_disarms_expect_values_on_non_array_tokens() {
        let mut scanner = RowScanner::default();
        scanner
            .feed(br#"{"values":1,"values":{},"values""other":[1]}"#)
            .unwrap();
        assert!(matches!(scanner.phase, ScannerPhase::Head(_)));
        let err = scanner.finish("test").unwrap_err().to_string();
        assert!(err.contains("non-JSON"), "{err}");
    }

    #[test]
    fn row_scanner_handles_empty_values_array_and_head_truncation() {
        let rows = scan(r#"{"data":{"values":[]},"errors":[]}"#, 2).unwrap();
        assert!(rows.is_empty());

        let err = scan(r#"{"data":{"val"#, 64).unwrap_err();
        assert!(err.contains("truncated"), "{err}");

        let err = scan(r#"{"data":{"val\"#, 64).unwrap_err();
        assert!(err.contains("truncated"), "{err}");

        let err = scan(r#"{"data":{"values":[}}"#, 64).unwrap_err();
        assert!(err.contains("non-JSON"), "{err}");
    }
}
