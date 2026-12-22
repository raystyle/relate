//! Cap-boundary table for the Bolt surface: each declared input cap at
//! exactly `N` (accepted) and `N + 1` (refused), through a real connection
//! to the in-process session fixture. A row names the typed outcome the
//! driver sees (the FAILURE code, or the connection close) and carries one
//! [`Expectation`]: the target, or a known gap that pins the current
//! behaviour and fails the moment it reaches the target. The rule and the
//! ticket-id check are `relate_test_support::cap_table`; adding a row is
//! described in `docs/testing/cap-boundary.md`.

use std::io::{ErrorKind, Write};
use std::net::TcpStream;

use relate_error::SYNTAX_ERROR_CODE;
use relate_test_support::cap_table::{assert_table_well_formed, judge, Expectation, KnownGap};

use crate::failures::REQUEST_INVALID_CODE;
use crate::framing::MAX_MESSAGE_BYTES;
use crate::packstream::{chunk_message, Pack, MAX_DEPTH};
use crate::requests::Message;
use crate::testutil::{connected_client, failure_map, field, success_map, try_read_msg};

/// The documented query-text cap (ADR-0257, `docs/api/bolt/spec.md`): 4 MiB.
pub(crate) const QUERY_CAP: usize = 4_194_304;

/// How long a probe waits for the server's reply before reporting
/// `Outcome::Other`. It only bounds a hang and is never compared to a
/// measured duration: a healthy run replies in milliseconds, so the figure
/// is generous enough for a heavily loaded machine.
const REPLY_HANG_GUARD: std::time::Duration = std::time::Duration::from_secs(60);

/// What a driver observes after sending the one request of a probe.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    /// The request was accepted (a SUCCESS reply).
    Accepted,
    /// A typed FAILURE with this Neo4j code.
    Failure(String),
    /// The server closed the connection (EOF or reset) with no reply.
    ClosedSilently,
    /// Anything else: a read timeout or an undecodable reply. No row expects
    /// it, so it fails the table instead of passing as a close.
    Other(ErrorKind),
}

/// The refusal a row expects at `N + 1`.
#[derive(Clone, Copy, Debug)]
enum Refusal {
    Failure(&'static str),
    ClosedSilently,
}

impl Refusal {
    fn matches(&self, outcome: &Outcome) -> bool {
        match (self, outcome) {
            (Self::Failure(code), Outcome::Failure(seen)) => code == seen,
            (Self::ClosedSilently, Outcome::ClosedSilently) => true,
            _ => false,
        }
    }
}

struct Row {
    cap: &'static str,
    /// The largest accepted size, in the cap's own unit.
    n: usize,
    /// How the probe builds the request for a size.
    probe: fn(usize) -> Outcome,
    /// What exactly `n` observes.
    at_n: Outcome,
    expectation: Expectation<Refusal>,
}

/// Read the reply to a request sent on `client` and classify it. Only EOF
/// and a reset count as a close; a timeout or a decode failure is `Other`.
fn observe(client: &mut TcpStream) -> Outcome {
    client.set_read_timeout(Some(REPLY_HANG_GUARD)).unwrap();
    match try_read_msg(client) {
        Ok(msg @ Pack::Struct { tag: 0x7F, .. }) => {
            Outcome::Failure(field(&failure_map(msg), "code").to_string())
        }
        Ok(msg) => {
            success_map(msg);
            Outcome::Accepted
        }
        Err(e) => match e.kind() {
            ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset | ErrorKind::BrokenPipe => {
                Outcome::ClosedSilently
            }
            kind => Outcome::Other(kind),
        },
    }
}

/// The RUN payload `RETURN 1` with one parameter `p` whose PackStream
/// bytes are `value`: hand-encoded because the client-side encoder shares
/// the limits being probed. The one envelope every raw probe builds on.
fn run_payload(value: &[u8]) -> Vec<u8> {
    let mut payload = vec![0xB3, Message::Run.signature(), 0x88];
    payload.extend_from_slice(b"RETURN 1");
    payload.extend_from_slice(&[0xA1, 0x81, b'p']);
    payload.extend_from_slice(value);
    payload.push(0xA0);
    payload
}

/// Send `payload` chunked and observe the reply. The write may fail once the
/// server has closed on an over-cap message; the reply says what happened.
fn send_raw_and_observe(payload: &[u8]) -> Outcome {
    let mut client = connected_client();
    let _ = client.write_all(&chunk_message(payload));
    let _ = client.flush();
    observe(&mut client)
}

/// A RUN whose statement text is exactly `bytes` long.
fn run_with_statement_bytes(bytes: usize) -> Outcome {
    let mut client = connected_client();
    let base = "RETURN 1";
    let statement = format!("{base}{}", " ".repeat(bytes - base.len()));
    assert_eq!(statement.len(), bytes);
    crate::testutil::send_run(&mut client, &statement);
    observe(&mut client)
}

/// A RUN whose parameter is `depth` nested lists.
fn run_with_param_depth(depth: usize) -> Outcome {
    let mut value = vec![0x91; depth];
    value.push(0xC0);
    send_raw_and_observe(&run_payload(&value))
}

/// A RUN whose whole PackStream payload is exactly `bytes` long: a small
/// statement carrying one string parameter that pads the message.
fn run_with_payload_bytes(bytes: usize) -> Outcome {
    let envelope = run_payload(&[0xD2, 0, 0, 0, 0]).len();
    let padding = bytes - envelope;
    let mut value = vec![0xD2];
    value.extend_from_slice(&(padding as u32).to_be_bytes());
    value.resize(value.len() + padding, b'x');
    let payload = run_payload(&value);
    assert_eq!(payload.len(), bytes);
    send_raw_and_observe(&payload)
}

fn rows() -> Vec<Row> {
    vec![
        Row {
            cap: "query text bytes (ADR-0257)",
            n: QUERY_CAP,
            probe: run_with_statement_bytes,
            at_n: Outcome::Accepted,
            expectation: Expectation::Target(Refusal::Failure(SYNTAX_ERROR_CODE)),
        },
        Row {
            // The RUN struct and its params map take two of the 128 levels,
            // so the parameter itself nests 126 lists.
            cap: "PackStream container depth (parameter lists inside a RUN)",
            n: MAX_DEPTH - 2,
            probe: run_with_param_depth,
            at_n: Outcome::Accepted,
            expectation: Expectation::Gap(KnownGap {
                ticket: "REL8-3926",
                reason: "a message nested past 128 levels is a fatal malformed frame: the \
                         connection closes with no FAILURE, unlike the decode-budget refusal \
                         (ADR-0577), which answers a recoverable FAILURE",
                target: Refusal::Failure(REQUEST_INVALID_CODE),
                current: Refusal::ClosedSilently,
            }),
        },
        Row {
            cap: "message payload bytes (MAX_WIRE_MESSAGE_BYTES)",
            n: MAX_MESSAGE_BYTES,
            probe: run_with_payload_bytes,
            at_n: Outcome::Accepted,
            expectation: Expectation::Gap(KnownGap {
                ticket: "REL8-3926",
                reason: "an over-cap message closes the connection with an io error \
                         (framing.rs `chunk`, ADR-0314 breach) instead of a typed FAILURE",
                target: Refusal::Failure(REQUEST_INVALID_CODE),
                current: Refusal::ClosedSilently,
            }),
        },
    ]
}

#[test]
fn every_bolt_cap_is_exact_at_n_and_refused_at_n_plus_1() {
    for row in rows() {
        let at_n = (row.probe)(row.n);
        assert_eq!(at_n, row.at_n, "cap `{}` at N = {}", row.cap, row.n);
        let over = (row.probe)(row.n + 1);
        judge(row.cap, &row.expectation, |refusal| refusal.matches(&over));
    }
}

#[test]
fn the_bolt_cap_table_is_well_formed() {
    let rows = rows();
    assert_table_well_formed(rows.iter().map(|r| (r.cap, &r.expectation)));
}
