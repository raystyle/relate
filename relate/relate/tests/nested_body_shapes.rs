//! The five nested-body call shapes stay within a band of each other
//! (REL8-3031): one sum over one stream, written as an inline expression,
//! an expression-bodied local function, a plain `CALL` subquery, a
//! query-bodied local function and a local procedure. The same five
//! statements ARE the `nested-bodies` corpus lane's: each is read from the
//! lane's committed query file, so editing a lane query changes the guard
//! with it. The lane times them over real LDBC data; this guard runs them
//! over a synthetic `Comment` stream in the test lane, with no data to
//! fetch.
//!
//! What it holds, and what it cannot:
//!
//! - It compares the shapes with *each other*, in one process, interleaved
//!   round-robin, by each shape's minimum over the repetitions, so machine
//!   load and run-to-run noise cancel out of the ratios.
//! - It catches a shape changing relative to the others: an inlined
//!   function silently falling back to the subquery rewrite (a many-fold
//!   jump), or a rewrite gaining or losing a nested pass.
//! - It cannot see a uniform slowdown of every shape, because the ratios
//!   cancel it. Absolute timings are the corpus lane's report.
//!
//! Execution is pinned to one query thread (`RELATE_QUERY_THREADS=1`).
//! With every core the expression-level shapes (the functions) fan out
//! across morsel workers while a clause-level `CALL` stays sequential, so
//! their ratio would depend on the machine's core count (measured: the
//! query function runs at 0.45x the `CALL` subquery on a many-core box and
//! at 2.3x with one thread). One thread makes every shape run the path
//! the ratios describe.
//!
//! The bands are two-sided on purpose: a rewrite that gets cheaper (the
//! single-layer procedure and `COLLECT` follow-ups) moves a ratio out of
//! its band, and the failing assertion names the constant to retune.
//!
//! The query-thread pin is a process-wide environment variable, so this
//! test is its own binary (`docs/testing/test-binaries.md`).

mod common;

use std::time::Instant;

/// Rows in the synthetic `Comment` stream: enough that each shape's run
/// dwarfs the timer, small enough to stay a test.
const ROWS: u32 = 50_000;
/// Interleaved repetitions per attempt; each shape's minimum is its time.
const REPS: usize = 9;
/// Attempts before the guard fails: one attempt preempted by a noisy
/// neighbour is allowed, a shape that is out of band on all of them is not.
const ATTEMPTS: usize = 3;

/// The five call shapes: the one list the statements, the timings and the
/// bands are all indexed by.
#[derive(Clone, Copy)]
enum Shape {
    Inline,
    ExpressionFunction,
    CallSubquery,
    QueryFunction,
    Procedure,
}

impl Shape {
    const ALL: [Shape; 5] = [
        Shape::Inline,
        Shape::ExpressionFunction,
        Shape::CallSubquery,
        Shape::QueryFunction,
        Shape::Procedure,
    ];

    fn name(self) -> &'static str {
        match self {
            Shape::Inline => "inline expression",
            Shape::ExpressionFunction => "expression-bodied function",
            Shape::CallSubquery => "CALL subquery",
            Shape::QueryFunction => "query-bodied function",
            Shape::Procedure => "procedure",
        }
    }

    /// The shape's corpus query file, header comments included.
    fn file(self) -> &'static str {
        match self {
            Shape::Inline => include_str!(
                "../../../testing/relate-query-latency/workloads/nested-bodies/queries/n01-inline-expression.cypher"
            ),
            Shape::ExpressionFunction => include_str!(
                "../../../testing/relate-query-latency/workloads/nested-bodies/queries/n02-expression-function.cypher"
            ),
            Shape::CallSubquery => include_str!(
                "../../../testing/relate-query-latency/workloads/nested-bodies/queries/n03-call-subquery.cypher"
            ),
            Shape::QueryFunction => include_str!(
                "../../../testing/relate-query-latency/workloads/nested-bodies/queries/n04-query-function.cypher"
            ),
            Shape::Procedure => include_str!(
                "../../../testing/relate-query-latency/workloads/nested-bodies/queries/n05-procedure.cypher"
            ),
        }
    }

    /// The statement: the file without its leading `//` header lines, the
    /// split the corpus loader makes (`relate_query_latency::split_header`).
    fn statement(self) -> String {
        let lines: Vec<&str> = self.file().trim().lines().collect();
        let body = lines
            .iter()
            .position(|line| !line.trim_start().starts_with("//"))
            .expect("a query file has a statement");
        lines[body..].join("\n").trim().to_string()
    }
}

/// How many shapes there are: the length every timing array shares.
const SHAPES: usize = Shape::ALL.len();

/// One ratio and its band: `numerator / denominator` of the shapes'
/// minimum times must lie in `[low, high]`.
struct Band {
    what: &'static str,
    numerator: Shape,
    denominator: Shape,
    low: f64,
    high: f64,
}

impl Band {
    fn ratio(&self, times: &[f64; SHAPES]) -> f64 {
        times[self.numerator as usize] / times[self.denominator as usize]
    }
}

//
// Each band covers the ratios measured on two platforms (one thread, 50,000
// rows, the minimum over nine interleaved repetitions) with room on both
// sides. The ratios repeat within +-5% on one machine, but they differ by up
// to 2x between machines: a macOS dev box measured the `CALL` subquery at
// 9x the expression function, the Linux CI runner at 4.6x (the nested pass
// is allocation-heavy, the expression is not). So a band is wide enough for
// that spread and narrow enough that the regressions it exists for stay far
// outside it: a lost inlining reads ~20 and ~0.45 on the first two bands,
// an added or removed nested pass moves the last two by ~2x.
const BANDS: [Band; 4] = [
    // The inlined function costs what the written expression costs
    // (measured 1.0 on the dev box, 1.0-1.6 loaded, 1.5 on CI). A
    // fall-back to the subquery rewrite is ~20x.
    Band {
        what: "expression function / inline expression",
        numerator: Shape::ExpressionFunction,
        denominator: Shape::Inline,
        low: 0.6,
        high: 3.0,
    },
    // A nested pass per row costs many times the expression it wraps
    // (measured 9 on the dev box, 16 loaded, 4.6 on CI). An expression
    // function that lost its inlining would be ~0.45 here.
    Band {
        what: "CALL subquery / expression function",
        numerator: Shape::CallSubquery,
        denominator: Shape::ExpressionFunction,
        low: 2.5,
        high: 30.0,
    },
    // The ADR-0382 rewrite nests a second pass inside the first, and the
    // lane's function keeps a `WITH` so it stays a query body (a lone
    // `RETURN ... LIMIT 1` is expanded into the call site, ADR-0924): the
    // `WITH` adds one one-row projection per call (measured 3.1-3.3 on the
    // dev box, 3.7-4.3 on CI; 2.2-2.6 for the lone-`RETURN` body). A removed
    // nested pass reads ~1.6-2.2, an added one ~5-6.5.
    Band {
        what: "query function / CALL subquery",
        numerator: Shape::QueryFunction,
        denominator: Shape::CallSubquery,
        low: 2.4,
        high: 5.6,
    },
    // The procedure rewrite does the same (measured 1.9-2.0 on the dev box,
    // 1.9-2.2 loaded, 1.7-1.8 on CI).
    Band {
        what: "procedure / CALL subquery",
        numerator: Shape::Procedure,
        denominator: Shape::CallSubquery,
        low: 1.3,
        high: 2.8,
    },
];

/// The gated connection on one query thread: the typed local-callables
/// opt-in (the suite's one gated-fixture construction), after the thread
/// pin, which has no typed carrier.
fn gated_connection() -> relate::Connection {
    std::env::set_var("RELATE_QUERY_THREADS", "1");
    common::fixtures::gated_connection(&[relate::PreviewFeature::LocalCallables])
}

/// Each shape's minimum wall time in milliseconds over [`REPS`]
/// interleaved repetitions, checking on the way that every shape answers
/// the one sum.
fn minimum_times(c: &mut relate::Connection, expected: &str) -> [f64; SHAPES] {
    let statements: Vec<String> = Shape::ALL.iter().map(|s| s.statement()).collect();
    let mut minimum = [f64::INFINITY; SHAPES];
    for rep in 0..REPS {
        // Rotate the starting shape so no shape always runs first.
        for step in 0..SHAPES {
            let shape = (step + rep) % SHAPES;
            let started = Instant::now();
            let result = c.query(&statements[shape]).unwrap();
            let millis = started.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(
                result.rows[0][0].to_string(),
                expected,
                "{} answers the one sum",
                Shape::ALL[shape].name()
            );
            minimum[shape] = minimum[shape].min(millis);
        }
    }
    minimum
}

/// The bands the attempt's times fall outside of, as readable lines.
fn violations(times: &[f64; SHAPES]) -> Vec<String> {
    BANDS
        .iter()
        .filter_map(|band| {
            let ratio = band.ratio(times);
            (!(band.low..=band.high).contains(&ratio)).then(|| {
                format!(
                    "{}: {ratio:.2} outside [{}, {}]",
                    band.what, band.low, band.high
                )
            })
        })
        .collect()
}

#[test]
fn the_five_call_shapes_stay_within_their_bands_of_each_other() {
    let mut c = gated_connection();
    c.query(&format!(
        "UNWIND range(1, {ROWS}) AS i CREATE (:Comment {{length: i % 977}})"
    ))
    .unwrap();
    // The sum every shape must answer, computed once by the control.
    let expected = c.query(&Shape::Inline.statement()).unwrap().rows[0][0].to_string();

    let mut last = Vec::new();
    for attempt in 1..=ATTEMPTS {
        let times = minimum_times(&mut c, &expected);
        eprintln!(
            "attempt {attempt}: {}",
            Shape::ALL
                .iter()
                .zip(times)
                .map(|(shape, ms)| format!("{} {ms:.1} ms", shape.name()))
                .collect::<Vec<_>>()
                .join(", ")
        );
        for band in &BANDS {
            eprintln!("  {}: {:.2}", band.what, band.ratio(&times));
        }
        last = violations(&times);
        if last.is_empty() {
            return;
        }
    }
    panic!(
        "the call shapes left their bands on all {ATTEMPTS} attempts:\n  {}\n\
         (a ratio below its band means a shape got cheaper: retune BANDS \
         deliberately; above it, a shape regressed against the others)",
        last.join("\n  ")
    );
}
