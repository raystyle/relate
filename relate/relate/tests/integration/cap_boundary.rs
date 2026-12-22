//! Cap-boundary table for the Rust API: each declared resource cap that can
//! be driven deterministically through `Database`, pinned at exactly `N`
//! (accepted) and `N + 1` (refused with the cap's typed error).
//!
//! The error is matched by variant and classification (`error_info`'s
//! Neo4j code and stage, the `Capacity` kind), never by message text. A cap
//! priced in estimated bytes (the graph cap, the expression cap, the WAL
//! payload cap) has no meaningful `N` in user terms until the price is
//! known, so its row reads the price from the refusal first, sets the cap to
//! exactly that figure on a fresh store, and then asserts `N` fits and
//! `N + 1` crosses.
//!
//! The query-text and nesting caps (ADR-0257) live in
//! `relate/relate/src/tests/stack_caps.rs`, a lib test, so the
//! `stack-release` CI lane runs them in the release profile. The rule and
//! the ticket-id check are `relate_test_support::cap_table`; adding a row
//! is described in `docs/testing/cap-boundary.md`.

use crate::common;

use relate::{
    error_info, CapacityKind, Error, ErrorStage, OpenOptions, Value, MAX_TRAVERSAL_DEPTH,
    MAX_TRAVERSAL_DEPTH_CEILING, MAX_VALUE_DEPTH,
};
use relate_error::{SEMANTIC_ERROR_CODE, SYNTAX_ERROR_CODE};
use relate_test_support::cap_table::{assert_table_well_formed, judge, Expectation};
use relate_test_support::uri;

/// The typed refusal a row expects at `N + 1`.
#[derive(Clone, Copy, Debug)]
enum Expect {
    /// The syntax class: `Error::Syntax` under the syntax code, a
    /// compile-stage failure.
    Syntax,
    /// `Error::Semantic` under the semantic code (an invalid open option).
    SemanticAtOpen,
    /// `Error::Execution` under the semantic code, a runtime-stage failure.
    Execution,
    /// `Error::Capacity` of the graph kind, whose priced size exceeds the
    /// limit.
    CapacityGraph,
    /// `Error::Capacity` of the expression kind.
    CapacityExpression,
    /// `Error::Capacity` of the WAL payload kind.
    CapacityWalPayload,
}

impl Expect {
    fn holds(&self, error: &Error) -> bool {
        let info = error_info(error);
        match (*self, error.unlocated()) {
            (Self::Syntax, Error::Syntax(_)) => {
                info.neo4j_code == SYNTAX_ERROR_CODE && info.stage == ErrorStage::Compile
            }
            (Self::SemanticAtOpen, Error::Semantic(_)) => info.neo4j_code == SEMANTIC_ERROR_CODE,
            (Self::Execution, Error::Execution(_)) => {
                info.neo4j_code == SEMANTIC_ERROR_CODE && info.stage == ErrorStage::Runtime
            }
            (
                Self::CapacityGraph,
                Error::Capacity {
                    used,
                    limit,
                    kind: CapacityKind::Graph { requested },
                },
            ) => used + requested > *limit,
            (
                Self::CapacityExpression,
                Error::Capacity {
                    kind: CapacityKind::Expression,
                    ..
                },
            )
            | (
                Self::CapacityWalPayload,
                Error::Capacity {
                    kind: CapacityKind::WalPayload,
                    ..
                },
            ) => true,
            _ => false,
        }
    }
}

struct Row {
    cap: &'static str,
    /// `N`: a documented figure, or, for a cap priced in estimated bytes,
    /// the figure at which the cap set to exactly the price of `N` admits
    /// `N`, read from the refusal of a pricing run first.
    n: fn() -> u64,
    /// Run the cap's probe at size `n` on a fresh store.
    probe: fn(u64) -> Result<(), Error>,
    /// The refusal at `N + 1`: the target, or a known gap.
    expectation: Expectation<Expect>,
}

/// Commit one node carrying a string property of `len` bytes.
fn create_with_string(conn: &mut relate::Connection, len: u64) -> Result<(), Error> {
    conn.query_with_params(
        "CREATE (:Big {p: $p})",
        common::values::params(&[("p", Value::String("x".repeat(len as usize).into()))]),
    )
    .map(|_| ())
}

// ---- probes ---------------------------------------------------------------

fn traversal_probe(hops: u64) -> Result<(), Error> {
    common::fixtures::connection()
        .query(&format!("MATCH (a)-[*1..{hops}]->(b) RETURN count(*) AS n"))
        .map(|_| ())
}

fn traversal_ceiling_probe(depth: u64) -> Result<(), Error> {
    // The probe is the open itself, so it goes through the seam's fallible form.
    common::env_seam::try_open(
        ":memory:",
        OpenOptions {
            max_traversal_depth: Some(u32::try_from(depth).expect("a u32 cap")),
            ..Default::default()
        },
    )
    .map(|_| ())
}

/// Nest a list `levels` deep through a `reduce` accumulator: the seed is
/// level 1 and each iteration wraps it once.
fn value_depth_probe(levels: u64) -> Result<(), Error> {
    common::fixtures::connection()
        .query(&format!(
            "RETURN reduce(acc = [], x IN range(1, {}) | [acc]) AS r",
            levels - 1
        ))
        .map(|_| ())
}

/// The WAL cap the table runs under: small, so the payload is a MiB.
const WAL_CAP: u64 = 1 << 20;

fn wal_probe_at(cap: u64, len: u64) -> Result<(), Error> {
    let dir = tempfile::tempdir().unwrap();
    let db = common::env_seam::open(
        uri(dir.path()),
        OpenOptions {
            wal_payload_limit: Some(cap),
            ..OpenOptions::default()
        },
    );
    let mut conn = db.connect().unwrap();
    create_with_string(&mut conn, len)
}

fn wal_probe(len: u64) -> Result<(), Error> {
    wal_probe_at(WAL_CAP, len)
}

/// How far below the record-overhead estimate the commit's own framing may
/// push the boundary: the commit record carries a few bytes the bare
/// oversized-record count does not (the transaction's own header), so the
/// largest accepted string sits a few bytes under `cap - overhead`.
const WAL_FRAMING_SLACK: u64 = 16;

/// The largest string length whose commit is accepted under [`WAL_CAP`]. The
/// refusal of an oversized record reports the bytes counted, which for one
/// string is the string plus a fixed record overhead; that estimate is
/// walked down to the first accepted length, within [`WAL_FRAMING_SLACK`].
/// Exactness of the cap itself, byte for byte, is pinned one layer down
/// (`relate-storage` `payload_cap_boundary_matches_the_previous_count`).
fn wal_fits() -> u64 {
    let oversized = 2 * WAL_CAP;
    let Err(Error::Capacity {
        used,
        kind: CapacityKind::WalPayload,
        ..
    }) = wal_probe_at(WAL_CAP, oversized)
    else {
        panic!("an oversized commit must be refused with the WAL payload capacity error");
    };
    let estimate = WAL_CAP - (used - oversized);
    (estimate - WAL_FRAMING_SLACK..=estimate)
        .rev()
        .find(|&len| wal_probe(len).is_ok())
        .unwrap_or_else(|| {
            panic!("no accepted commit within {WAL_FRAMING_SLACK} bytes of the estimate {estimate}")
        })
}

/// The refusal a probe run on a store capped at `limit` returns, unwrapped.
fn refusal(result: Result<(), Error>) -> Error {
    result.expect_err("the pricing run is capped at 1 byte and must be refused")
}

/// The graph cap's exact price of one node carrying a string of `len`
/// bytes, on an empty store: `used + requested` read from the refusal.
const GRAPH_STRING_LEN: u64 = 5000;

fn graph_probe_at(limit: u64, len: u64) -> Result<(), Error> {
    let mut conn = common::fixtures::connection_with(OpenOptions {
        logical_graph_size_limit: Some(limit),
        ..OpenOptions::default()
    });
    create_with_string(&mut conn, len)
}

fn graph_limit_fitting_the_string() -> u64 {
    match refusal(graph_probe_at(1, GRAPH_STRING_LEN)) {
        Error::Capacity {
            used,
            kind: CapacityKind::Graph { requested },
            ..
        } => used + requested,
        other => panic!("expected the graph capacity refusal, got {other:?}"),
    }
}

fn graph_probe(len: u64) -> Result<(), Error> {
    graph_probe_at(graph_limit_fitting_the_string(), len)
}

/// `range(1, n)` allocates one exact buffer, priced per slot.
const RANGE_SLOTS: u64 = 5000;

fn expression_probe_at(limit: u64, slots: u64) -> Result<(), Error> {
    let mut conn = common::fixtures::connection_with(OpenOptions {
        expression_memory_limit: Some(limit),
        ..OpenOptions::default()
    });
    conn.query(&format!("RETURN size(range(1, {slots})) AS s"))
        .map(|_| ())
}

fn expression_limit_fitting_the_range() -> u64 {
    match refusal(expression_probe_at(1, RANGE_SLOTS)) {
        Error::Capacity {
            used,
            kind: CapacityKind::Expression,
            ..
        } => used,
        other => panic!("expected the expression capacity refusal, got {other:?}"),
    }
}

fn expression_probe(slots: u64) -> Result<(), Error> {
    expression_probe_at(expression_limit_fitting_the_range(), slots)
}

// ---- the table --------------------------------------------------------------

fn rows() -> Vec<Row> {
    let target = |cap, n, probe, expect| Row {
        cap,
        n,
        probe,
        expectation: Expectation::Target(expect),
    };
    vec![
        target(
            "explicit traversal hop bound (max_traversal_depth default)",
            || u64::from(MAX_TRAVERSAL_DEPTH),
            traversal_probe,
            Expect::Syntax,
        ),
        target(
            "max_traversal_depth open option (ceiling)",
            || u64::from(MAX_TRAVERSAL_DEPTH_CEILING),
            traversal_ceiling_probe,
            Expect::SemanticAtOpen,
        ),
        target(
            "value container depth (MAX_VALUE_DEPTH)",
            || u64::from(MAX_VALUE_DEPTH),
            value_depth_probe,
            Expect::Execution,
        ),
        target(
            "per-commit WAL payload bytes (wal_payload_limit)",
            wal_fits,
            wal_probe,
            Expect::CapacityWalPayload,
        ),
        target(
            "graph size (logical_graph_size_limit)",
            || GRAPH_STRING_LEN,
            graph_probe,
            Expect::CapacityGraph,
        ),
        target(
            "per-allocation expression bytes (expression_memory_limit)",
            || RANGE_SLOTS,
            expression_probe,
            Expect::CapacityExpression,
        ),
    ]
}

#[test]
fn every_cap_is_exact_at_n_and_refused_at_n_plus_1() {
    for row in rows() {
        let n = (row.n)();
        if let Err(error) = (row.probe)(n) {
            panic!("cap `{}` must accept N = {n}: {error:?}", row.cap);
        }
        let refused = (row.probe)(n + 1);
        judge(row.cap, &row.expectation, |expect| {
            refused.as_ref().is_err_and(|error| expect.holds(error))
        });
    }
}

#[test]
fn the_rust_cap_table_is_well_formed() {
    let rows = rows();
    assert_table_well_formed(rows.iter().map(|row| (row.cap, &row.expectation)));
}
