use super::*;

const STREAM_CLOSED: &str = "the server closed the response stream";

fn read_error_message(kind: std::io::ErrorKind) -> String {
    let e = std::io::Error::new(kind, "Peer disconnected");
    mid_statement_read_error("http://test/db/neo4j/query/v2", e).to_string()
}

#[test]
fn connection_reset_class_read_errors_carry_the_stream_closed_hint() {
    for kind in [
        std::io::ErrorKind::ConnectionReset,
        std::io::ErrorKind::BrokenPipe,
        std::io::ErrorKind::UnexpectedEof,
    ] {
        let msg = read_error_message(kind);
        assert!(msg.contains("mid-statement"), "{kind:?}: {msg}");
        assert!(msg.contains("Peer disconnected"), "{kind:?}: {msg}");
        assert!(msg.contains(STREAM_CLOSED), "{kind:?}: {msg}");
        assert!(!msg.contains("debug build"), "{kind:?}: {msg}");
        assert!(!msg.contains("oversubscribed"), "{kind:?}: {msg}");
    }
}

#[test]
fn other_read_errors_keep_the_plain_text() {
    let msg = read_error_message(std::io::ErrorKind::TimedOut);
    assert!(msg.contains("mid-statement"), "{msg}");
    assert!(msg.contains("Peer disconnected"), "{msg}");
    assert!(!msg.contains(STREAM_CLOSED), "{msg}");
}

#[test]
fn a_mid_stream_read_failure_is_mapped_through_the_read_error_helper() {
    struct FailingReader {
        head: Option<&'static [u8]>,
    }
    impl Read for FailingReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            match self.head.take() {
                Some(head) => {
                    buf[..head.len()].copy_from_slice(head);
                    Ok(head.len())
                }
                None => Err(std::io::Error::new(
                    std::io::ErrorKind::ConnectionReset,
                    "Peer disconnected",
                )),
            }
        }
    }
    let reader = FailingReader {
        head: Some(br#"{"data":{"values":[[1]],"#),
    };
    let err = stream_v2_rows(reader, "http://test/db/neo4j/query/v2", &mut |_| Ok(())).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains(STREAM_CLOSED), "{msg}");
}

#[test]
fn truncate_for_error_caps_length() {
    let long = "x".repeat(MAX_ERROR_BODY + 50);
    let out = truncate_for_error(&long);
    assert!(out.len() < long.len());
    assert!(out.contains("truncated"));
    assert_eq!(truncate_for_error("short"), "short");
}

#[test]
fn truncate_for_error_strips_unsafe_chars() {
    let out = truncate_for_error("bad\u{1b}\u{202e}body");
    assert_eq!(out, "badbody");
    assert!(!out.chars().any(relate_core::is_unsafe_output_char));
}

#[test]
fn truncate_for_error_strips_unsafe_chars_after_cap() {
    let long = format!("\u{1b}{}", "x".repeat(MAX_ERROR_BODY + 10));
    let out = truncate_for_error(&long);
    assert!(out.contains("truncated"));
    assert!(!out.chars().any(relate_core::is_unsafe_output_char));
}

#[test]
fn parse_v2_response_strips_unsafe_chars_from_non_json_body() {
    let text = "{\"errors\":[{\"message\":\"boom\u{1b}\u{202e}\"}]}";
    let err = parse_v2_response(text).unwrap_err();
    assert!(matches!(err, LoadError::Body(_)));
    let msg = err.to_string();
    assert!(!msg.contains('\u{1b}'), "raw ESC leaked: {msg:?}");
    assert!(!msg.contains('\u{202e}'), "raw RLO leaked: {msg:?}");
}

#[test]
fn parse_v2_response_strips_unsafe_chars_from_missing_data_values() {
    let text = "{\"data\":{\"fields\":[\"n\u{202e}\"]}}";
    let err = parse_v2_response(text).unwrap_err();
    match err {
        LoadError::Body(msg) => {
            assert!(
                msg.starts_with("v2 response missing data.values on success:"),
                "{msg:?}"
            );
            assert!(!msg.contains('\u{202e}'), "raw RLO leaked: {msg:?}");
            assert!(!msg.chars().any(relate_core::is_unsafe_output_char));
        }
        other => panic!("expected LoadError::Body, got {other:?}"),
    }
}
