//! Cap-boundary table for the `relate` CLI's limit flags: each flag's cap at
//! exactly `N` (accepted, exit 0) and `N + 1` (refused with the typed exit
//! class, ADR-0430 §5: a refused flag value is a usage error, exit 2; a
//! statement the engine refuses at run time is a runtime failure, exit 1).
//! A row names the exit code, never the message. Where the behaviour is not
//! the target one, a `KnownGap` pins the current behaviour and fails the
//! moment it reaches the target. The rule and the ticket-id check are
//! `relate_test_support::cap_table`; adding a row is described in
//! `docs/testing/cap-boundary.md`.
//!
//! Floors read the other way: `n` is the smallest accepted value and
//! `refused` the value just below it.

use relate_test_support::cap_table::{assert_table_well_formed, judge, Expectation, KnownGap};

use crate::support;
use support::CliRunOptions as Opts;

/// What a run shows the caller: the exit code and, for a statement the run
/// refused, the error envelope's `kind` (`--jsonl` prints it on stdout, the
/// closed vocabulary of the spec's query-run errors table).
#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    exit: i32,
    kind: Option<String>,
    /// `(kept, total)` of a result the row cap cut (the envelope's
    /// `rowCap`), none when the result was whole.
    cut: Option<(u64, u64)>,
}

/// The shape of an outcome as a row states it: the exit class, the error
/// kind and the row-cap cut. Not always a refusal (`SUCCESS` is one).
#[derive(Clone, Copy, Debug)]
struct Refusal {
    exit: i32,
    kind: Option<&'static str>,
    cut: Option<(u64, u64)>,
}

impl Refusal {
    const fn new(exit: i32, kind: Option<&'static str>) -> Self {
        Refusal {
            exit,
            kind,
            cut: None,
        }
    }

    fn matches(&self, outcome: &Outcome) -> bool {
        outcome.exit == self.exit && outcome.kind.as_deref() == self.kind && outcome.cut == self.cut
    }
}

/// One run of the binary: the exit code and stdout (stderr only in the
/// panic message of a run that ended without an exit code).
fn exec(args: &[&str]) -> (i32, String) {
    let (status, stdout, stderr) = support::run_cli(Opts::new(args));
    let exit = status
        .code()
        .unwrap_or_else(|| panic!("{args:?} ended without an exit code: {stderr}"));
    (exit, stdout)
}

/// One run: `--jsonl` first, so a refused statement carries its envelope
/// (a flag-value refusal exits before any output and has none).
fn run(args: &[&str]) -> Outcome {
    let mut all = vec!["--jsonl"];
    all.extend_from_slice(args);
    let (exit, stdout) = exec(&all);
    // `--jsonl` stdout is JSON lines by construction: a line that does not
    // parse is a broken run, not an absent envelope.
    let kind = stdout
        .lines()
        .map(|line| {
            serde_json::from_str::<serde_json::Value>(line)
                .unwrap_or_else(|e| panic!("{all:?} printed a non-JSON line ({e}): {line}"))
        })
        .find_map(|json| json["error"]["kind"].as_str().map(str::to_owned));
    let cut = stdout
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("parsed above"))
        .find_map(|json| {
            json.get("rowCap").map(|row_cap| {
                (
                    row_cap["kept"].as_u64().expect("rowCap.kept"),
                    row_cap["total"].as_u64().expect("rowCap.total"),
                )
            })
        });
    Outcome { exit, kind, cut }
}

/// A run that succeeded whole.
const SUCCESS: Refusal = Refusal::new(0, None);
/// The flag parser admitted the value; the engine then refused the statement
/// for the pool it names (kind `resource`).
const POOL_TOO_SMALL: Refusal = Refusal::new(1, Some("resource"));
/// A refused flag value: the usage class, no envelope.
const USAGE: Refusal = Refusal::new(2, None);
/// A statement the engine refused for a limit: the runtime class, kind
/// `capacity`.
const CAPACITY: Refusal = Refusal::new(1, Some("capacity"));
/// A statement rejected at admission: the validation class, kind `syntax`.
const REJECTED: Refusal = Refusal::new(6, Some("syntax"));

struct Row {
    cap: &'static str,
    /// The boundary: the accepted size both probes derive from (for a
    /// floor, the smallest accepted value).
    n: u64,
    /// The run at the accepted size `n`.
    at_n: fn(u64) -> Outcome,
    /// What the accepted size shows: success, unless the flag's own floor
    /// admits a value the engine then cannot run under.
    admitted: Refusal,
    /// The run just past the boundary, given `n`.
    over: fn(u64) -> Outcome,
    /// The refusal at `N + 1`: the target, or a known gap.
    expectation: Expectation<Refusal>,
}

impl Row {
    /// A row whose accepted size succeeds and whose refused size shows
    /// `refusal`.
    fn target(
        cap: &'static str,
        n: u64,
        at_n: fn(u64) -> Outcome,
        over: fn(u64) -> Outcome,
        refusal: Refusal,
    ) -> Self {
        Row {
            cap,
            n,
            at_n,
            admitted: SUCCESS,
            over,
            expectation: Expectation::Target(refusal),
        }
    }

    /// The accepted size shows `admitted` instead of success.
    fn admitting(self, admitted: Refusal) -> Self {
        Row { admitted, ..self }
    }

    /// The refused size shows the gap's current behaviour, not the target.
    fn known_gap(self, gap: KnownGap<Refusal>) -> Self {
        Row {
            expectation: Expectation::Gap(gap),
            ..self
        }
    }
}

/// A flag value run: `relate FLAG VALUE 'RETURN 1'`.
fn flag_value(flag: &str, value: &str) -> Outcome {
    run(&[flag, value, "RETURN 1 AS n"])
}

/// A CSV of `bytes` bytes under a cap flag, loaded through the CLI.
fn load_csv(cap_flag: Option<u64>, bytes: u64) -> Outcome {
    let root = support::tempdir();
    std::fs::write(
        root.path().join("f.csv"),
        vec![b'x'; usize::try_from(bytes).expect("the cap fits in memory")],
    )
    .unwrap();
    let root = root.path().to_str().unwrap();
    let mut args = vec!["--load-csv-dir", root];
    let cap = cap_flag.map(|cap| cap.to_string());
    if let Some(cap) = &cap {
        args.extend(["--load-csv-max-bytes", cap]);
    }
    args.push("LOAD CSV FROM 'f.csv' AS row RETURN row[0] AS first");
    run(&args)
}

const CSV_FLAG_CAP: u64 = 10;
/// The `--max-traversal-depth` the hop-bound row runs under.
const HOP_CAP: u64 = 3;
/// The rows of the result the `--max-rows` row cuts.
const RESULT_ROWS: u64 = 5;

/// The LOAD CSV byte cap is refused as `execution`, an untyped string (the
/// engine has no capacity kind for it yet).
fn csv_gap() -> KnownGap<Refusal> {
    KnownGap {
        ticket: "REL8-3923",
        reason: "the per-file LOAD CSV byte cap is an untyped execution error \
                 (csv/errors.rs); the target is a typed capacity kind",
        target: CAPACITY,
        current: Refusal::new(1, Some("execution")),
    }
}

fn rows() -> Vec<Row> {
    let target = Row::target;
    vec![
        target(
            "--load-csv-max-bytes ceiling (64 MiB)",
            relate::LOAD_CSV_MAX_BYTES_CEILING,
            |n| flag_value("--load-csv-max-bytes", &n.to_string()),
            |n| flag_value("--load-csv-max-bytes", &(n + 1).to_string()),
            USAGE,
        ),
        target(
            "--load-csv-max-bytes floor (1 byte)",
            1,
            |n| flag_value("--load-csv-max-bytes", &n.to_string()),
            |n| flag_value("--load-csv-max-bytes", &(n - 1).to_string()),
            USAGE,
        ),
        target(
            "LOAD CSV file bytes under --load-csv-max-bytes",
            CSV_FLAG_CAP,
            |n| load_csv(Some(n), n),
            |n| load_csv(Some(n), n + 1),
            CAPACITY,
        )
        .known_gap(csv_gap()),
        target(
            "LOAD CSV file bytes under the default cap (8 MiB)",
            relate::DEFAULT_LOAD_CSV_MAX_BYTES,
            |n| load_csv(None, n),
            |n| load_csv(None, n + 1),
            CAPACITY,
        )
        .known_gap(csv_gap()),
        target(
            "--max-traversal-depth ceiling",
            u64::from(relate::MAX_TRAVERSAL_DEPTH_CEILING),
            |n| flag_value("--max-traversal-depth", &n.to_string()),
            |n| flag_value("--max-traversal-depth", &(n + 1).to_string()),
            USAGE,
        ),
        target(
            "--max-traversal-depth floor (1 hop)",
            1,
            |n| flag_value("--max-traversal-depth", &n.to_string()),
            |n| flag_value("--max-traversal-depth", &(n - 1).to_string()),
            USAGE,
        ),
        target(
            "explicit hop bound under --max-traversal-depth",
            HOP_CAP,
            |n| hop_bound(n, n),
            |n| hop_bound(n, n + 1),
            REJECTED,
        ),
        target(
            "--concurrent-logical-workspace-limit floor (1 byte)",
            1,
            |n| flag_value("--concurrent-logical-workspace-limit", &n.to_string()),
            |n| flag_value("--concurrent-logical-workspace-limit", &(n - 1).to_string()),
            USAGE,
        )
        .admitting(POOL_TOO_SMALL),
        // `n` is how many bytes short of the node's exact price the limit is.
        target(
            "--logical-graph-size-limit (the priced size of one node)",
            0,
            graph_limit,
            |n| graph_limit(n + 1),
            CAPACITY,
        ),
        target(
            "--expression-memory-limit (the priced size of one range)",
            0,
            expression_limit,
            |n| expression_limit(n + 1),
            CAPACITY,
        ),
        target(
            "--max-rows over a result of N rows (the cut is not a failure)",
            RESULT_ROWS,
            max_rows_over_five,
            |n| max_rows_over_five(n - 1),
            Refusal {
                cut: Some((RESULT_ROWS - 1, RESULT_ROWS)),
                ..SUCCESS
            },
        ),
    ]
}

/// `MATCH (a)-[*..hops]->(b)` under `--max-traversal-depth cap`.
fn hop_bound(cap: u64, hops: u64) -> Outcome {
    run(&[
        "--max-traversal-depth",
        &cap.to_string(),
        &format!("MATCH (a)-[*1..{hops}]->(b) RETURN count(*) AS n"),
    ])
}

const GRAPH_STRING_LEN: usize = 5000;
const RANGE_SLOTS: u64 = 5000;

fn big_node() -> String {
    format!("CREATE (:Big {{p: '{}'}})", "x".repeat(GRAPH_STRING_LEN))
}

/// The engine's refusal of `query` under a limit of 1 byte: the price the
/// statement needs, as `(used, kind)` of the typed capacity error.
fn priced(options: relate::OpenOptions, query: &str) -> (u64, relate::CapacityKind) {
    let db = relate::Database::open_with(":memory:", options).unwrap();
    match db.connect().unwrap().query(query) {
        Err(relate::Error::Capacity { used, kind, .. }) => (used, kind),
        other => panic!("expected a capacity refusal, got {other:?}"),
    }
}

/// The cap that exactly fits one node, priced by the engine on an empty
/// store (`used + requested` of the refusal under a 1-byte cap).
fn graph_limit_fitting_the_node() -> u64 {
    let (used, kind) = priced(
        relate::OpenOptions {
            logical_graph_size_limit: Some(1),
            ..Default::default()
        },
        &big_node(),
    );
    match kind {
        relate::CapacityKind::Graph { requested } => used + requested,
        other => panic!("expected the graph capacity kind, got {other:?}"),
    }
}

/// The node under a limit `short` bytes below its exact price.
fn graph_limit(short: u64) -> Outcome {
    let limit = (graph_limit_fitting_the_node() - short).to_string();
    run(&["--logical-graph-size-limit", &limit, &big_node()])
}

fn range_query() -> String {
    format!("RETURN size(range(1, {RANGE_SLOTS})) AS s")
}

/// The expression cap that exactly fits one range, priced by the engine.
fn expression_limit_fitting_the_range() -> u64 {
    let (used, kind) = priced(
        relate::OpenOptions {
            expression_memory_limit: Some(1),
            ..Default::default()
        },
        &range_query(),
    );
    assert!(matches!(kind, relate::CapacityKind::Expression), "{kind:?}");
    used
}

fn expression_limit(short: u64) -> Outcome {
    let limit = (expression_limit_fitting_the_range() - short).to_string();
    run(&["--expression-memory-limit", &limit, &range_query()])
}

/// A five-row result under `--max-rows cap`: the outcome carries the
/// typed truncation record (`rowCap`), if any.
fn max_rows_over_five(cap: u64) -> Outcome {
    run(&[
        "--max-rows",
        &cap.to_string(),
        &format!("UNWIND range(1, {RESULT_ROWS}) AS i RETURN i"),
    ])
}

#[test]
fn every_cli_cap_is_exact_at_n_and_refused_at_n_plus_1() {
    for row in rows() {
        let accepted = (row.at_n)(row.n);
        assert!(
            row.admitted.matches(&accepted),
            "cap `{}` at N: {accepted:?}",
            row.cap
        );
        let over = (row.over)(row.n);
        judge(row.cap, &row.expectation, |expected| {
            expected.matches(&over)
        });
    }
}

#[test]
fn the_cli_cap_table_is_well_formed() {
    let rows = rows();
    assert_table_well_formed(rows.iter().map(|r| (r.cap, &r.expectation)));
}
