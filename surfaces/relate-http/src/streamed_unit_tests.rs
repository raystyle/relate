//! Socket-free unit tests for [`Gate`]'s state transitions: buffering to
//! streaming switch, row refusals before and after the head, and broken-sink
//! stickiness.
//!
//! Loopback end-to-end streaming tests live in `streamed_tests.rs` (reached
//! through `server::tests`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use relate::Database;
use relate_test_support::loopback::{dechunk, split_response};

use super::*;
use crate::v2_envelope::tests::body_json;

fn sample_query_result() -> QueryResult {
    let db = Database::open(":memory:").unwrap();
    db.connect().unwrap().query("RETURN 1 AS n").unwrap()
}

fn sample_node() -> Value {
    let db = Database::open(":memory:").unwrap();
    let result = db.connect().unwrap().query("CREATE (n) RETURN n").unwrap();
    result.rows[0][0].clone()
}

fn threshold_value(seed: &str) -> Value {
    Value::String(seed.repeat(STREAM_THRESHOLD_BYTES).into())
}

struct RecordingSink {
    bytes: Arc<Mutex<Vec<u8>>>,
    fail: Arc<AtomicBool>,
}

impl RecordingSink {
    fn new() -> (Self, Arc<Mutex<Vec<u8>>>, Arc<AtomicBool>) {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let fail = Arc::new(AtomicBool::new(false));
        (
            Self {
                bytes: Arc::clone(&bytes),
                fail: Arc::clone(&fail),
            },
            bytes,
            fail,
        )
    }
}

impl Write for RecordingSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(io::Error::from(io::ErrorKind::BrokenPipe));
        }
        self.bytes.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn open_gate<'a, W: Write>(writer: &'a mut W, namespace: Namespace) -> Gate<'a, W> {
    let mut gate = Gate::new(
        writer,
        namespace,
        ResponseMediaType::Json,
        Head {
            extra_headers: &[],
            accept_encoding: None,
        },
    );
    assert_eq!(
        gate.on_event(StreamEvent::Columns(vec!["x".into()])),
        BatchFlow::Continue
    );
    gate
}

fn prime_streaming<'a>(
    writer: &'a mut RecordingSink,
    bytes: &Arc<Mutex<Vec<u8>>>,
    namespace: Namespace,
) -> Gate<'a, RecordingSink> {
    let mut gate = open_gate(writer, namespace);
    assert_eq!(
        gate.on_event(StreamEvent::Batch(vec![vec![threshold_value("a")]])),
        BatchFlow::Continue
    );
    let written = bytes.lock().unwrap();
    let (head, _) = split_response(&written);
    assert!(head.starts_with("HTTP/1.1 200 "));
    drop(written);
    gate
}

fn assert_buffered_error(streamed: Streamed, bytes: &Arc<Mutex<Vec<u8>>>, expected: &str) {
    let Streamed::Buffered(reply) = streamed else {
        panic!("expected buffered error reply");
    };
    assert!(bytes.lock().unwrap().is_empty());
    assert_eq!(reply.status, 400);
    assert!(body_json(&reply)["errors"][0]["message"]
        .as_str()
        .unwrap()
        .contains(expected));
}

fn assert_broken_stays_broken(mut gate: Gate<'_, RecordingSink>, bytes: &Arc<Mutex<Vec<u8>>>) {
    let len_at_break = bytes.lock().unwrap().len();
    assert_eq!(
        gate.on_event(StreamEvent::Batch(vec![vec![sample_node()]])),
        BatchFlow::Stop
    );
    assert_eq!(bytes.lock().unwrap().len(), len_at_break);
    let err = match gate.finish(Ok(sample_query_result()), false) {
        Err(err) => err,
        Ok(_) => panic!("broken state must fail finish with IO error"),
    };
    assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
    assert_eq!(bytes.lock().unwrap().len(), len_at_break);
}

fn parse_chunked_json(raw: &[u8]) -> serde_json::Value {
    let (_, frames) = split_response(raw);
    let (body, _) = dechunk(frames);
    serde_json::from_slice(&body).unwrap()
}

fn assert_in_band_error(parsed: &serde_json::Value, expected: &str) {
    assert!(parsed["errors"][0]["message"]
        .as_str()
        .unwrap()
        .contains(expected));
    assert!(parsed.get("bookmarks").is_none());
}

#[test]
fn buffering_finishes_on_ok_and_engine_error() {
    let (mut sink, bytes, _fail) = RecordingSink::new();
    let mut gate = open_gate(&mut sink, Namespace::Neo4j);
    assert_eq!(
        gate.on_event(StreamEvent::Batch(vec![vec![Value::Int(1)]])),
        BatchFlow::Continue
    );
    let Streamed::Buffered(reply) = gate.finish(Ok(sample_query_result()), false).unwrap() else {
        panic!("below-threshold batch stays buffered");
    };
    assert!(bytes.lock().unwrap().is_empty());
    assert_eq!(reply.status, 200);
    assert_eq!(
        body_json(&reply)["data"]["values"],
        serde_json::json!([[1]])
    );

    let (mut err_sink, err_bytes, _err_fail) = RecordingSink::new();
    let mut err_gate = open_gate(&mut err_sink, Namespace::Neo4j);
    assert_eq!(
        err_gate.on_event(StreamEvent::Batch(vec![vec![Value::Int(1)]])),
        BatchFlow::Continue
    );
    let streamed = err_gate
        .finish(Err(Error::execution("boom")), false)
        .unwrap();
    assert_buffered_error(streamed, &err_bytes, "boom");
}

#[test]
fn refusal_before_head_transitions_to_terminal_and_wins_over_outcome() {
    let (mut sink, bytes, _fail) = RecordingSink::new();
    let mut gate = open_gate(&mut sink, Namespace::System);
    assert_eq!(
        gate.on_event(StreamEvent::Batch(vec![vec![sample_node()]])),
        BatchFlow::Stop
    );
    assert_eq!(
        gate.on_event(StreamEvent::Batch(vec![vec![Value::Int(1)]])),
        BatchFlow::Stop
    );
    let streamed = gate.finish(Ok(sample_query_result()), false).unwrap();
    assert_buffered_error(streamed, &bytes, "no element ids");
}

#[test]
fn refusal_after_head_writes_in_band_error_and_ignores_later_events() {
    let (mut sink, bytes, _fail) = RecordingSink::new();
    let mut gate = prime_streaming(&mut sink, &bytes, Namespace::System);

    assert_eq!(
        gate.on_event(StreamEvent::Batch(vec![vec![sample_node()]])),
        BatchFlow::Stop
    );
    assert_eq!(
        gate.on_event(StreamEvent::Batch(vec![vec![Value::Int(99)]])),
        BatchFlow::Stop
    );

    let streamed = gate.finish(Ok(sample_query_result()), false).unwrap();
    assert!(matches!(streamed, Streamed::Done));

    let parsed = parse_chunked_json(&bytes.lock().unwrap());
    assert_eq!(parsed["data"]["values"].as_array().unwrap().len(), 1);
    assert_in_band_error(&parsed, "no element ids");
}

#[test]
fn broken_during_switch_stays_broken_on_later_refused_rows() {
    let (mut sink, bytes, fail) = RecordingSink::new();
    fail.store(true, Ordering::SeqCst);
    let mut gate = open_gate(&mut sink, Namespace::System);
    assert_eq!(
        gate.on_event(StreamEvent::Batch(vec![vec![threshold_value("a")]])),
        BatchFlow::Stop
    );
    assert_broken_stays_broken(gate, &bytes);
}

#[test]
fn broken_during_streaming_stays_broken_on_later_refused_rows() {
    let (mut sink, bytes, fail) = RecordingSink::new();
    let mut gate = prime_streaming(&mut sink, &bytes, Namespace::System);

    fail.store(true, Ordering::SeqCst);
    assert_eq!(
        gate.on_event(StreamEvent::Batch(vec![vec![threshold_value("b")]])),
        BatchFlow::Stop
    );
    assert_broken_stays_broken(gate, &bytes);
}

#[test]
fn streaming_engine_error_writes_in_band_error() {
    let (mut sink, bytes, _fail) = RecordingSink::new();
    let gate = prime_streaming(&mut sink, &bytes, Namespace::Neo4j);
    let streamed = gate
        .finish(Err(Error::execution("late failure")), false)
        .unwrap();
    assert!(matches!(streamed, Streamed::Done));

    let parsed = parse_chunked_json(&bytes.lock().unwrap());
    assert_in_band_error(&parsed, "late failure");
}
