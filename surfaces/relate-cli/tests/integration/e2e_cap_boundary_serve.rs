//! `relate serve --max-connections N` at exactly `N` and `N + 1` open
//! connections (ADR-0110: an over-cap connection is accepted, then closed).
//! Deterministic by construction, no retry: readiness is the startup banner
//! on stderr (printed once both listeners are bound), so no probe
//! connection ever holds a slot; N connections are then opened in order on
//! one listener and held mid-request (the kernel queues them FIFO, so the
//! accept loop admits exactly those N), the `N + 1`th sends a whole request
//! and is accepted last, past the cap, so it is closed without an answer,
//! while each of the N completes afterwards with a 200, which proves all N
//! were admitted. Timeouts are only a backstop against a hung server.
//!
//! Compiled only when both surface features are in the build (the serve
//! harness's gate); see `docs/testing/cap-boundary.md`.

#![cfg(all(feature = "http", feature = "mcp"))]

use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use relate_test_support::loopback::{post, status_code};

use crate::support;
use support::serve::ServeChild;
use support::serve::{auth_header, free_port, graph_db, spawn_serve_with, AUTH};
use support::tempdir;

/// The cap under test.
const CAP: usize = 2;
/// A server that neither answers nor closes fails the read instead of hanging it.
const READ_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the server may take to print its banners before the run fails.
const STARTUP_BACKSTOP: Duration = Duration::from_secs(60);

/// Stops the server on every exit path, a failing assertion included.
struct Stop(Option<ServeChild>);

impl Drop for Stop {
    fn drop(&mut self) {
        if let Some(child) = self.0.take() {
            child.stop();
        }
    }
}

fn connect(port: u16) -> TcpStream {
    let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(READ_TIMEOUT)).unwrap();
    stream
}

/// What one connection saw.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Seen {
    /// The status of an answered request.
    Status(u16),
    /// The server closed the connection without an answer.
    Closed,
}

fn read_outcome(stream: &mut TcpStream) -> Seen {
    let mut raw = Vec::new();
    // A reset is how a closed connection can surface when unread bytes were
    // pending: the same outcome as an orderly close. Any other error (a
    // stalled server, a timeout) is not a close and fails the test.
    match stream.read_to_end(&mut raw) {
        Ok(_) if raw.is_empty() => return Seen::Closed,
        Ok(_) => {}
        Err(e) if matches!(e.kind(), ErrorKind::ConnectionReset | ErrorKind::BrokenPipe) => {
            return Seen::Closed
        }
        Err(e) => panic!("reading the connection failed unexpectedly: {e}"),
    }
    let status = status_code(&raw);
    Seen::Status(status)
}

/// The startup banners that say a listener is bound and serving.
const BANNERS: [&str; 2] = ["HTTP enabled on", "MCP (streamable HTTP) listening on"];

/// Wait for every banner line without opening a connection. The backstop
/// timeout only fails a server that never starts.
fn wait_until_listening(lines: &Receiver<String>) {
    let mut pending = BANNERS.to_vec();
    while !pending.is_empty() {
        let line = lines
            .recv_timeout(STARTUP_BACKSTOP)
            .unwrap_or_else(|e| panic!("serve never printed {pending:?}: {e}"));
        pending.retain(|banner| !line.contains(banner));
    }
}

/// Hold `CAP` connections mid-request, send a whole request on one more,
/// then finish the held ones: the held ones are all answered, the extra one
/// is closed.
fn hold_cap_then_exceed(port: u16, wire: &str) -> Vec<Seen> {
    let (head, last) = wire.split_at(wire.len() - 1);
    let mut held: Vec<TcpStream> = (0..CAP)
        .map(|_| {
            let mut stream = connect(port);
            stream.write_all(head.as_bytes()).unwrap();
            stream
        })
        .collect();
    let mut extra = connect(port);
    // The write may race the close; the read tells which it was.
    let _ = extra.write_all(wire.as_bytes());
    assert_eq!(
        read_outcome(&mut extra),
        Seen::Closed,
        "the N + 1th connection"
    );
    held.iter_mut()
        .map(|stream| {
            stream.write_all(last.as_bytes()).unwrap();
            read_outcome(stream)
        })
        .collect()
}

#[test]
fn max_connections_admits_n_and_closes_the_n_plus_1th() {
    let dir = tempdir();
    let db = graph_db(&dir);
    let (http_port, mcp_port) = (free_port(), free_port());
    let mut server = spawn_serve_with(
        &db,
        http_port,
        mcp_port,
        Some(AUTH),
        &["--max-connections", &CAP.to_string()],
    );
    let lines = server.stderr_lines();
    let _stop = Stop(Some(server));
    wait_until_listening(&lines);
    let wire = post(
        "/db/neo4j/query/v2",
        r#"{"statement": "RETURN 1 AS n"}"#,
        Some(&auth_header()),
    );
    let answers = hold_cap_then_exceed(http_port, &wire);
    assert_eq!(answers, vec![Seen::Status(200); CAP]);
}
