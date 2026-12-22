//! Cap-boundary table for the HTTP Query API: each declared input cap at
//! exactly `N` (accepted) and `N + 1` (refused), over a real loopback
//! socket on an ephemeral port. A row names the typed outcome (the status
//! and, for a JSON refusal, the GQLSTATUS code in the error envelope) and,
//! where the current behaviour is not the target one, a [`KnownGap`] that
//! pins the current behaviour and fails the moment it reaches the target.
//! The rule and the ticket-id check are `relate_test_support::cap_table`;
//! adding a row is described in `docs/testing/cap-boundary.md`.

use relate::Database;
use relate_auth::AuthConfig;
use relate_test_support::cap_table::{assert_table_well_formed, judge, Expectation, KnownGap};
use relate_test_support::loopback::{exchange, post, request, LOOPBACK_HOST};

use crate::http::{MAX_HEADERS, MAX_HEADER_BYTES};
use crate::server::tests::start;
use crate::HttpConfig;

/// The body cap the table's server runs under: small, so the exact-cap
/// body is a few KiB; the code path is the one the 16 MiB default takes.
const BODY_CAP: usize = 4096;

/// The deepest container nesting serde_json accepts in a request body: its
/// recursion limit is 128 and refuses the 128th open container.
const JSON_DEPTH_LIMIT: usize = 127;

/// What the client sees: the status line's code and the first error code of
/// the envelope when the body is a JSON error envelope.
#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    status: u16,
    error_code: Option<String>,
}

#[derive(Clone, Copy, Debug)]
struct Expect {
    status: u16,
    /// The envelope's first error `code` (a GQLSTATUS); `None` leaves the
    /// code unconstrained.
    code: Option<&'static str>,
}

impl Expect {
    fn matches(&self, outcome: &Outcome) -> bool {
        outcome.status == self.status
            && self
                .code
                .is_none_or(|code| outcome.error_code.as_deref() == Some(code))
    }
}

struct Row {
    cap: &'static str,
    n: usize,
    probe: fn(u16, usize) -> Outcome,
    /// The refusal at `n + 1`: the target, or a known gap.
    expectation: Expectation<Expect>,
}

/// The server the table runs against: an in-memory store under [`BODY_CAP`].
fn start_server() -> u16 {
    let mut config = HttpConfig::new(AuthConfig::None);
    config.max_body_bytes = BODY_CAP;
    start(Database::open(":memory:").unwrap(), config)
}

fn outcome(port: u16, wire: &str) -> Outcome {
    let (status, body) = exchange(port, wire.as_bytes());
    // A refusal's body is always the JSON error envelope; a body that is not
    // JSON is a broken reply, not a missing code.
    let error_code = (status != 200).then(|| {
        let json: serde_json::Value = serde_json::from_str(&body)
            .unwrap_or_else(|e| panic!("status {status} with a non-JSON body: {e}: {body}"));
        json["errors"][0]["code"]
            .as_str()
            .unwrap_or_else(|| panic!("status {status} without an error code: {body}"))
            .to_owned()
    });
    Outcome { status, error_code }
}

const QUERY_PATH: &str = "/db/neo4j/query/v2";

/// A query request whose body is exactly `bytes` long (trailing JSON
/// whitespace pads it).
fn body_of_bytes(bytes: usize) -> String {
    let json = r#"{"statement":"RETURN 1 AS x"}"#;
    format!("{json}{}", " ".repeat(bytes - json.len()))
}

fn post_body_bytes(port: u16, bytes: usize) -> Outcome {
    let body = body_of_bytes(bytes);
    assert_eq!(body.len(), bytes);
    outcome(port, &post(QUERY_PATH, &body, None))
}

/// A request head of exactly `bytes` bytes (request line through the blank
/// line), padded by one filler header.
fn get_head_bytes(port: u16, bytes: usize) -> Outcome {
    let bare = request("GET", "/", LOOPBACK_HOST, &[("x-pad", "")]);
    let padded = request(
        "GET",
        "/",
        LOOPBACK_HOST,
        &[("x-pad", &"p".repeat(bytes - bare.len()))],
    );
    assert_eq!(padded.len(), bytes);
    outcome(port, &padded)
}

/// A request carrying exactly `count` headers (`host` included).
fn get_header_count(port: u16, count: usize) -> Outcome {
    let names: Vec<String> = (0..count - 1).map(|i| format!("x-h{i}")).collect();
    let headers: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), "v")).collect();
    outcome(port, &request("GET", "/", LOOPBACK_HOST, &headers))
}

/// A query request whose JSON nests exactly `depth` containers: the root
/// object, `parameters`, then lists.
fn post_json_depth(port: u16, depth: usize) -> Outcome {
    let lists = depth - 2;
    let body = format!(
        r#"{{"statement":"RETURN $p AS p","parameters":{{"p":{}1{}}}}}"#,
        "[".repeat(lists),
        "]".repeat(lists)
    );
    outcome(port, &post(QUERY_PATH, &body, None))
}

const ACCEPTED: Expect = Expect {
    status: 200,
    code: None,
};

/// The GQLSTATUS the envelope carries for a refused request body or head.
const GENERAL_ERROR: &str = "42000";

/// The GQLSTATUS the envelope carries for a request body that is not valid
/// JSON (here: past the recursion limit).
const INVALID_BODY: &str = "42N06";

fn rows() -> Vec<Row> {
    let general = Expect {
        status: 400,
        code: Some(GENERAL_ERROR),
    };
    vec![
        Row {
            cap: "request body bytes (max_body_bytes)",
            n: BODY_CAP,
            probe: post_body_bytes,
            expectation: Expectation::Gap(KnownGap {
                ticket: "REL8-3927",
                reason: "the body cap answers 400 `malformed request: body too large` \
                         (admission.rs `read_request_body`); an over-cap body is \
                         conventionally 413, and docs/api/http/spec.md names neither: a \
                         wire-status contract question, escalate before changing",
                target: Expect {
                    status: 413,
                    code: None,
                },
                current: general,
            }),
        },
        Row {
            cap: "request head bytes (MAX_HEADER_BYTES)",
            n: MAX_HEADER_BYTES,
            probe: get_head_bytes,
            expectation: Expectation::Gap(KnownGap {
                ticket: "REL8-3927",
                reason: "the head cap answers 400 `headers too large` (admission.rs \
                         `read_request_head`); 431 is the conventional status and \
                         docs/api/http/spec.md names neither: a wire-status contract question",
                target: Expect {
                    status: 431,
                    code: None,
                },
                current: general,
            }),
        },
        Row {
            cap: "request header count (MAX_HEADERS)",
            n: MAX_HEADERS,
            probe: get_header_count,
            expectation: Expectation::Gap(KnownGap {
                ticket: "REL8-3927",
                reason: "more than 128 headers answers 400 (httparse TooManyHeaders mapped to \
                         malformed); 431 is the conventional status and docs/api/http/spec.md \
                         names neither: a wire-status contract question",
                target: Expect {
                    status: 431,
                    code: None,
                },
                current: general,
            }),
        },
        Row {
            cap: "request JSON nesting depth (serde_json recursion limit)",
            n: JSON_DEPTH_LIMIT,
            probe: post_json_depth,
            expectation: Expectation::Target(Expect {
                status: 400,
                code: Some(INVALID_BODY),
            }),
        },
    ]
}

#[test]
fn every_http_cap_is_exact_at_n_and_refused_at_n_plus_1() {
    let port = start_server();
    for row in rows() {
        let at_n = (row.probe)(port, row.n);
        assert!(
            ACCEPTED.matches(&at_n),
            "cap `{}` at N = {}: {at_n:?}",
            row.cap,
            row.n
        );
        let over = (row.probe)(port, row.n + 1);
        judge(row.cap, &row.expectation, |expect| expect.matches(&over));
    }
}

#[test]
fn the_http_cap_table_is_well_formed() {
    let rows = rows();
    assert_table_well_formed(rows.iter().map(|r| (r.cap, &r.expectation)));
}
