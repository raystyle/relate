//! Statement memory meter oracle (measurement only).
//!
//! Compares, per plan operator and per scale, what the statement ledger says
//! a statement retained (`TokenLedger` peak, read from `PROFILE`'s
//! `statement_peak_working_set_bytes`) with what a counting global allocator
//! saw the process hold while the statement ran. It asserts no ratio; it
//! asserts that NonBreakers stay flat (`meter_oracle/flatness.rs`, with its
//! shrink-only known-not-flat list). The other assertions are structural: every corpus case ran at
//! every scale, every measurement window opened was closed, the meter stayed
//! under an absurd bound, and the classification of plan operators
//! (`meter_oracle/classify.rs`) is exhaustive at compile time and agrees
//! with the statements of the corpus.
//!
//! Own binary because it installs a `#[global_allocator]`
//! (`docs/testing/test-binaries.md`): a sibling test sharing the process
//! would allocate inside the measurement window. It also holds exactly one
//! `#[test]`, which runs every case serially, so no other test thread of
//! this process can pollute a window. The window is process-global (atomics,
//! not thread-local) so the worker threads of parallel morsel execution are
//! counted too.
//!
//! Cases on the shared read-only graph run once unmeasured before the
//! measured run (plan cache and lazily built read caches are one-time state,
//! not retention that scales with the statement); every writer run gets a
//! store of its own. Each case is measured by a plain run (allocator peak,
//! no `PROFILE` bookkeeping) and a `PROFILE` run of the same statement (the
//! meter), against a `RETURN 1` baseline on the same store; see `report.rs`.
//! The allocator is the workspace's one counting allocator,
//! `relate_test_support::counting_alloc`.
//!
//! Units: real bytes are allocator bytes (requested sizes, including
//! capacity slack and allocator-level structures the plan never charges);
//! the meter is logical bytes (the engine's own size model of retained
//! values). A constant factor between them is expected; the growth shape
//! across the scales is what the measurement is for.
//!
//! Run: `cargo test -p relate --test meter_oracle -- --nocapture`. Set
//! `RELATE_METER_REPORT=<path>` to also write the JSON report.

#[path = "meter_oracle/allocator.rs"]
mod allocator;
#[path = "meter_oracle/classify.rs"]
mod classify;
#[path = "meter_oracle/corpus.rs"]
mod corpus;
#[path = "meter_oracle/detector_checks.rs"]
mod detector_checks;
#[path = "meter_oracle/flatness.rs"]
mod flatness;
#[path = "meter_oracle/report.rs"]
mod report;
#[path = "meter_oracle/vocabulary.rs"]
mod vocabulary;

use relate::Database;
use relate_test_support::counting_alloc::Counting;

use allocator::{Footprint, Window};
use classify::{classify as classification, kinds_in, Classification};
use corpus::{cases, render, Case, Owner, Setup, SCALES};
use report::Measurement;
use vocabulary::ClauseKind;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The meter may never exceed this, whatever the statement: an absurd bound,
/// not a ratio.
const ABSURD_METER_BYTES: u64 = 1 << 30;

fn run(conn: &mut relate::Connection, statement: &str) -> relate::QueryResult {
    conn.query(statement)
        .unwrap_or_else(|e| panic!("`{statement}` failed: {e}"))
}

fn open_db() -> Database {
    Database::open(":memory:").expect("an in-memory store opens")
}

fn open_csv_db(import_dir: &std::path::Path) -> Database {
    Database::open_with(
        ":memory:",
        relate::OpenOptions {
            load_csv_dir: Some(import_dir.to_path_buf()),
            ..relate::OpenOptions::default()
        },
    )
    .expect("an in-memory store with an import directory opens")
}

fn graph_db(n: usize) -> Database {
    let db = open_db();
    let mut conn = db.connect().expect("a connection opens");
    for statement in corpus::graph_fixture(n) {
        run(&mut conn, &statement);
    }
    db
}

/// Write the scale's CSV (one header, `n` rows) into the import directory
/// and return its name there.
fn write_csv(dir: &std::path::Path, n: usize) -> String {
    let name = format!("rows-{n}.csv");
    let mut text = String::from("id,name\n");
    for i in 0..n {
        text.push_str(&format!("{i},name-{i}\n"));
    }
    std::fs::write(dir.join(&name), text).expect("the CSV is written");
    name
}

/// One statement inside a window: its allocator footprint, and its result.
fn windowed(conn: &mut relate::Connection, statement: &str) -> (Footprint, relate::QueryResult) {
    let window = Window::open();
    let result = run(conn, statement);
    let footprint = window.footprint();
    drop(window);
    (footprint, result)
}

/// The stores one scale's cases run on: the shared read-only graph, and a
/// fresh store per run for everything else. A writer therefore never sees
/// the effect of another run of itself.
struct Stores<'a> {
    shared: relate::Connection,
    dir: &'a std::path::Path,
    scale: usize,
}

impl Stores<'_> {
    /// Run `f` on the store `case` runs against. On the shared graph the
    /// statement runs once unmeasured first, so one-time state (plan cache,
    /// lazily built read caches) is not charged to the window.
    fn on<T>(
        &mut self,
        case: &Case,
        statement: &str,
        f: impl FnOnce(&mut relate::Connection) -> T,
    ) -> T {
        match case.setup {
            Setup::Graph => {
                run(&mut self.shared, statement);
                f(&mut self.shared)
            }
            Setup::Fresh(seed) => {
                let db = open_db();
                let mut conn = db.connect().expect("a connection opens");
                if let Some(seed) = seed {
                    run(&mut conn, &seed(self.scale));
                }
                f(&mut conn)
            }
            Setup::Csv => {
                let db = open_csv_db(self.dir);
                f(&mut db.connect().expect("a connection opens"))
            }
        }
    }
}

/// Measure one case: the allocator peak of a plain run (no `PROFILE`
/// bookkeeping in it) beside the baseline of `RETURN 1` on the same store,
/// and the meter and allocator peak of a `PROFILE` run of the same
/// statement on an identical store.
fn measure(stores: &mut Stores<'_>, case: &Case, csv: &str) -> Measurement {
    let scale = stores.scale;
    let statement = render(case.template, scale, csv);
    let (baseline, real_plain) = stores.on(case, &statement, |conn| {
        // One unmeasured `RETURN 1` first: the baseline is the empty
        // statement's steady cost, not the connection's first-query cost.
        run(conn, "RETURN 1");
        let baseline = windowed(conn, "RETURN 1").0.peak_bytes;
        (baseline, windowed(conn, &statement).0)
    });
    let (profile_footprint, profiled) = stores.on(case, &statement, |conn| {
        windowed(conn, &format!("PROFILE {statement}"))
    });
    let meter = profiled
        .plan
        .as_deref()
        .expect("PROFILE carries a plan")
        .root
        .statement_peak_working_set_bytes
        .expect("every corpus statement holds ledger workspace under PROFILE");
    Measurement {
        case: case.id,
        owner: case.owner,
        role: classify::role_of(case),
        scale,
        statement,
        real_plain_bytes: real_plain.peak_bytes,
        alloc_count: real_plain.alloc_count,
        alloc_bytes: real_plain.alloc_bytes,
        real_profile_bytes: profile_footprint.peak_bytes,
        baseline_bytes: baseline,
        meter_peak_bytes: meter,
    }
}

fn measure_all(corpus: &[Case]) -> Vec<Measurement> {
    let dir = tempfile::tempdir().expect("a temp directory");
    let mut rows = Vec::new();
    for scale in SCALES {
        let csv = write_csv(dir.path(), scale);
        let shared = graph_db(scale);
        let mut stores = Stores {
            shared: shared.connect().expect("a connection opens"),
            dir: dir.path(),
            scale,
        };
        for case in corpus {
            rows.push(measure(&mut stores, case, &csv));
        }
    }
    rows
}

/// The classification's own tables: every named case exists, and every kind
/// the lowering produces has a witness statement that parses to it.
fn check_tables(corpus: &[Case]) {
    for &kind in ClauseKind::ALL {
        if let Classification::Cases(cases) = classification(kind) {
            for (id, _) in cases {
                assert!(
                    corpus.iter().any(|c| c.id == *id),
                    "{kind:?} names {id:?}, which is not in the corpus"
                );
            }
        }
        let Some(text) = classify::witness(kind) else {
            continue;
        };
        let witness = relate_front::parse_and_lower(text)
            .unwrap_or_else(|e| panic!("witness for {kind:?} does not parse: {e}"));
        let mut kinds = Vec::new();
        kinds_in(&witness, &mut kinds);
        assert!(
            kinds.contains(&kind),
            "the witness for {kind:?} has {kinds:?}"
        );
    }
    // The one kind the lowering never produces: `SHOW INDEXES` lowers to
    // `Catalog`.
    let unwitnessed: Vec<ClauseKind> = ClauseKind::ALL
        .iter()
        .copied()
        .filter(|kind| classify::witness(*kind).is_none())
        .collect();
    assert_eq!(unwitnessed, [ClauseKind::ShowIndexes]);
}

/// The corpus against the tables: every case is classified by its owner and
/// its statement contains a clause (or `UNION` arms) of that owner. An
/// expression owner is checked for its role only: confirming that a template
/// still contains its comprehension, reduce or quantifier would need an
/// expression walker this harness does not otherwise carry.
fn check_corpus(corpus: &[Case]) {
    for case in corpus {
        // Panics unless the owner's classification lists the case.
        classify::role_of(case);
        let query = relate_front::parse_and_lower(&render(case.template, 100, "x.csv"))
            .unwrap_or_else(|e| panic!("{:?} does not parse: {e}", case.id));
        match case.owner {
            Owner::Clause(kind) => {
                let mut kinds = Vec::new();
                kinds_in(&query, &mut kinds);
                assert!(
                    kinds.contains(&kind),
                    "{:?} has no {kind:?} clause",
                    case.id
                );
            }
            Owner::UnionArms => {
                assert!(
                    classify::has_union_arms(&query),
                    "{:?} has no UNION arms",
                    case.id
                )
            }
            Owner::Expression(_) => {}
        }
    }
}

#[test]
fn the_meter_is_measured_against_allocator_peaks_per_operator() {
    // Pure checks first: they allocate, so they run before any window opens.
    detector_checks::run();
    let corpus = cases();
    check_tables(&corpus);
    check_corpus(&corpus);

    // One query thread: parallel morsel workers make allocator peaks vary
    // run to run, and the gate needs numbers that repeat exactly.
    let rows = relate_core::with_query_threads(1, || measure_all(&corpus));
    report::print_table(&rows);
    report::print_growth(&rows);
    if let Some(path) = std::env::var_os("RELATE_METER_REPORT") {
        let json = report::to_json(&rows);
        std::fs::write(
            path,
            serde_json::to_string_pretty(&json).expect("the report is JSON"),
        )
        .expect("the report is written");
    }

    let violations = flatness::violations(&report::growths(&rows), flatness::KNOWN_NOT_FLAT);
    assert!(
        violations.is_empty(),
        "flatness violations:\n{}",
        violations.join("\n")
    );
    assert_eq!(
        rows.len(),
        corpus.len() * SCALES.len(),
        "every case ran at every scale"
    );
    // Two windows per case (plain, `PROFILE`) and one baseline per case.
    assert_eq!(allocator::windows_opened(), rows.len() * 3);
    assert!(allocator::windows_balanced(), "every window was closed");
    for m in &rows {
        assert!(
            m.meter_peak_bytes < ABSURD_METER_BYTES,
            "{:?} at {}: meter {} is absurd",
            m.case,
            m.scale,
            m.meter_peak_bytes
        );
    }
}
