//! The wasm surface's declared caps pinned at exactly `N` (accepted) and
//! `N + 1` (refused): the ADR-0257 query-text cap through `execute`,
//! `classify` and `executeScript`, and the caps of the open `options` object
//! (`docs/api/wasm/spec.md`). The nesting rows run in `tests/input-caps.test.mjs`
//! (see `text_row`). Layer rules and the shrink-only known-gap list:
//! `docs/testing/cap-boundary.md`.
//!
//! These run under the wasm-bindgen Node runner on `wasm32-unknown-unknown`,
//! with no worker thread.
//!
//! A refusal reaches a page as text: an `error` envelope for a statement,
//! a thrown `JsError` for an open. The class is the head the engine's
//! error classification renders and `docs/api/wasm/spec.md` documents
//! (`syntax error: `, `semantic error: `), matched as a head, never by the
//! message body.

use js_sys::JsString;
use relate::{
    CapacityKind, Database, Error, OpenOptions, PreviewFeature, MAX_TRAVERSAL_DEPTH,
    MAX_TRAVERSAL_DEPTH_CEILING,
};
use relate_parser::parser::{MAX_NESTING_DEPTH, MAX_QUERY_BYTES};
use relate_test_support::cap_table::{judge, Expectation};
use relate_test_support::input_caps::{self, Answer, InputCap};
use serde_json::{json, Value};
use wasm_bindgen::JsValue;
use wasm_bindgen_test::wasm_bindgen_test;

use super::envelope_of;
use crate::{js_error_message, RelateDb};

/// The refusal class a wasm caller sees, by its documented wire head.
#[derive(Clone, Copy, Debug)]
enum Refusal {
    /// An `error` envelope whose text opens `syntax error: `.
    Syntax,
    /// A thrown open error whose text opens `semantic error: `.
    SemanticAtOpen,
    /// A thrown open error: the options object itself is malformed.
    InvalidOptions,
    /// An `error` envelope for the graph-size cap.
    Capacity,
    /// An `error` envelope for the per-allocation expression cap: the
    /// engine's authored wording is the only class marker the wire carries.
    ExpressionBudget,
}

impl Refusal {
    fn head(self) -> &'static str {
        match self {
            Self::Syntax => "syntax error: ",
            Self::SemanticAtOpen => "semantic error: ",
            Self::InvalidOptions => "invalid RelateDb options: ",
            Self::Capacity => "capacity exceeded: ",
            Self::ExpressionBudget => "This statement tried to build a single value of ",
        }
    }

    fn matches(self, observed: &Result<(), String>) -> bool {
        matches!(observed, Err(text) if text.starts_with(self.head()))
    }
}

/// Every row's expectation at `N + 1`: the target, no known gap.
const SYNTAX: Expectation<Refusal> = Expectation::Target(Refusal::Syntax);

/// The shared table (`relate_test_support::input_caps`) under the parser's
/// own caps.
fn rows() -> Vec<InputCap> {
    input_caps::rows(MAX_QUERY_BYTES, MAX_NESTING_DEPTH as usize)
}

/// A fresh handle with the preview features a row needs (ADR-0371),
/// through the constructor's own parameter.
fn table_handle(preview: &[PreviewFeature]) -> RelateDb {
    let names = preview
        .iter()
        .map(|feature| feature.kebab_name())
        .collect::<Vec<_>>()
        .join(",");
    RelateDb::new(None, Some(names), None)
        .unwrap_or_else(|e| panic!("open: {}", js_error_message(e)))
}

fn run(handle: &mut RelateDb, statement: &str) -> Value {
    envelope_of(&handle.execute(JsString::from(statement), None, None))
}

/// The statement's outcome as the page sees it: the error text, or `Ok`.
fn outcome(envelope: &Value) -> Result<(), String> {
    match envelope["error"].as_str() {
        None => Ok(()),
        Some(text) => Err(text.to_owned()),
    }
}

/// The JSON a successful row at `n` must return in its one cell.
fn expected_cell(answer: Answer, n: usize) -> Option<Value> {
    match answer {
        Answer::Any => None,
        Answer::True => Some(json!(true)),
        Answer::One => Some(json!(1)),
        Answer::OneWrappedInLists => {
            Some((0..n).fold(json!(1), |inner, _| Value::Array(vec![inner])))
        }
    }
}

/// The envelope of a row's statement at `N`: no error and, when the row
/// has one, its one answer cell.
fn assert_answer(row: &InputCap, envelope: &Value) {
    assert!(
        envelope["error"].is_null(),
        "cap `{}` must accept N = {}: {}",
        row.cap,
        row.n,
        envelope["error"]
    );
    if let Some(expected) = expected_cell(row.answer, row.n) {
        let rows = envelope["rows"].as_array().expect("rows");
        let cells: Vec<&Value> = rows
            .iter()
            .flat_map(|r| r.as_object().expect("a row object").values())
            .collect();
        assert!(
            cells == [&expected],
            "cap `{}` at N = {} must return one cell {expected}: got {rows:?}",
            row.cap,
            row.n
        );
    }
}

/// `classify` shares the parser's refusal.
fn assert_classify_refuses(handle: &mut RelateDb, row: &InputCap) {
    let statement = (row.build)(row.n + 1);
    let classified = envelope_of(&handle.classify(JsString::from(statement.as_str()), None));
    judge(row.cap, &SYNTAX, |r| r.matches(&outcome(&classified)));
}

/// The query-text row, through the surface's three statement verbs. The
/// nesting rows are not run here: they sit within a few tens of percent of
/// the host's call stack, so their outcome depends on the harness's own
/// stack depth and the engine's tier; each runs instead in a fresh process on
/// a fresh instance (`tests/input-caps.test.mjs`, over the statements
/// `tests/input_cap_statements.rs` renders from the shared table).
fn text_row() -> InputCap {
    rows()
        .into_iter()
        .find(|row| row.n == MAX_QUERY_BYTES)
        .expect("the table has the query-text row")
}

#[wasm_bindgen_test]
fn the_text_cap_is_exact_at_n_and_refused_at_n_plus_1_on_wasm() {
    let row = text_row();
    let mut handle = table_handle(row.preview);
    assert_answer(&row, &run(&mut handle, &(row.build)(row.n)));
    let refused = outcome(&run(&mut handle, &(row.build)(row.n + 1)));
    judge(row.cap, &SYNTAX, |r| r.matches(&refused));
    assert_classify_refuses(&mut handle, &row);
    // A refusal is an envelope, not a trap: the handle stays usable.
    assert!(run(&mut handle, "RETURN 1 AS ok")["error"].is_null());
}

// ---- the open options object -------------------------------------------------

/// The page's options object, as the JS value the constructor takes.
fn options_object(options: &Value) -> JsValue {
    js_sys::JSON::parse(&options.to_string()).expect("the options text is JSON")
}

fn open_with(options: &Value) -> Result<RelateDb, String> {
    RelateDb::new(None, None, Some(options_object(options))).map_err(js_error_message)
}

/// The probe's outcome as the page sees it, on a fresh handle.
fn probe(options: &Value, statement: &str) -> Result<(), String> {
    let mut handle = open_with(options).unwrap_or_else(|e| panic!("open {options}: {e}"));
    outcome(&run(&mut handle, statement))
}

fn hop_statement(hops: u64) -> String {
    format!("MATCH (a)-[*1..{hops}]->(b) RETURN count(*) AS n")
}

/// The engine's own price of a statement, read on this same target through
/// the typed API (a wasm32 `usize` prices differently from a 64-bit one, so
/// the figure is never carried over from a native run): the cap set to 1
/// refuses, and the refusal names the amount.
fn priced_by_the_engine(options: OpenOptions, statement: &str) -> Error {
    let db = Database::open_with(":memory:", options).expect("open");
    db.connect()
        .expect("connect")
        .query(statement)
        .expect_err("a 1-byte cap refuses")
}

const GRAPH_STRING_LEN: usize = 5000;
const RANGE_SLOTS: u64 = 5000;

fn create_string(len: usize) -> String {
    format!("CREATE (:Big {{p: '{}'}})", "x".repeat(len))
}

fn graph_limit_fitting_the_string() -> u64 {
    match priced_by_the_engine(
        OpenOptions {
            logical_graph_size_limit: Some(1),
            ..OpenOptions::default()
        },
        &create_string(GRAPH_STRING_LEN),
    ) {
        Error::Capacity {
            used,
            kind: CapacityKind::Graph { requested },
            ..
        } => used + requested,
        other => panic!("expected the graph capacity refusal, got {other:?}"),
    }
}

fn expression_limit_fitting_the_range() -> u64 {
    let statement = format!("RETURN size(range(1, {RANGE_SLOTS})) AS s");
    match priced_by_the_engine(
        OpenOptions {
            expression_memory_limit: Some(1),
            ..OpenOptions::default()
        },
        &statement,
    ) {
        Error::Capacity {
            used,
            kind: CapacityKind::Expression,
            ..
        } => used,
        other => panic!("expected the expression capacity refusal, got {other:?}"),
    }
}

/// The largest memo budget (whole MiB) whose byte form fits a `u64`.
const MAX_MEMO_BUDGET_MIB: u64 = u64::MAX >> 20;

/// One open-parameter row: a cap, its `N`, a probe that runs the cap at a
/// size on a fresh handle, and the refusal expected at `N + 1`.
struct OpenRow {
    cap: &'static str,
    n: fn() -> u64,
    probe: fn(u64) -> Result<(), String>,
    expectation: Expectation<Refusal>,
}

fn open_rows() -> Vec<OpenRow> {
    let target = |cap, n, probe, refusal| OpenRow {
        cap,
        n,
        probe,
        expectation: Expectation::Target(refusal),
    };
    vec![
        target(
            "explicit traversal hop bound (maxTraversalDepth default)",
            || u64::from(MAX_TRAVERSAL_DEPTH),
            |hops| probe(&json!({}), &hop_statement(hops)),
            Refusal::Syntax,
        ),
        target(
            "explicit traversal hop bound (maxTraversalDepth: 700)",
            || 700,
            |hops| probe(&json!({"maxTraversalDepth": 700}), &hop_statement(hops)),
            Refusal::Syntax,
        ),
        target(
            "maxTraversalDepth option (ceiling 10000)",
            || u64::from(MAX_TRAVERSAL_DEPTH_CEILING),
            |depth| open_with(&json!({ "maxTraversalDepth": depth })).map(|_| ()),
            Refusal::SemanticAtOpen,
        ),
        target(
            "expressionMemoBudget option (MiB, u64::MAX >> 20)",
            || MAX_MEMO_BUDGET_MIB,
            |mib| open_with(&json!({ "expressionMemoBudget": mib })).map(|_| ()),
            Refusal::SemanticAtOpen,
        ),
        target(
            "logicalGraphSizeLimit (bytes, priced by the engine)",
            || GRAPH_STRING_LEN as u64,
            |len| {
                let limit = graph_limit_fitting_the_string();
                probe(
                    &json!({ "logicalGraphSizeLimit": limit }),
                    &create_string(len as usize),
                )
            },
            Refusal::Capacity,
        ),
        target(
            "expressionMemoryLimit (bytes, priced by the engine)",
            || RANGE_SLOTS,
            |slots| {
                let limit = expression_limit_fitting_the_range();
                probe(
                    &json!({ "expressionMemoryLimit": limit }),
                    &format!("RETURN size(range(1, {slots})) AS s"),
                )
            },
            Refusal::ExpressionBudget,
        ),
    ]
}

#[wasm_bindgen_test]
fn every_open_parameter_cap_is_exact_at_n_and_refused_at_n_plus_1_on_wasm() {
    for row in open_rows() {
        let n = (row.n)();
        (row.probe)(n).unwrap_or_else(|e| panic!("cap `{}` must accept N = {n}: {e}", row.cap));
        let observed = (row.probe)(n + 1);
        judge(row.cap, &row.expectation, |r| r.matches(&observed));
    }
}

/// Pin one refusal of the edges test: the observation is the class.
fn assert_refused(label: &str, refusal: Refusal, observed: &Result<(), String>) {
    judge(label, &Expectation::Target(refusal), |r| {
        r.matches(observed)
    });
}

/// The lower edges and the values that mean "off", each one step from the
/// refusal beside them.
#[wasm_bindgen_test]
fn the_lower_edges_of_the_open_options_are_exact() {
    let refused = |options: Value| open_with(&options).map(|_| ());
    // maxTraversalDepth: 1 through the ceiling.
    open_with(&json!({"maxTraversalDepth": 1})).expect("1 is the smallest depth");
    assert_refused(
        "maxTraversalDepth 0",
        Refusal::SemanticAtOpen,
        &refused(json!({"maxTraversalDepth": 0})),
    );
    // A depth of one hop admits `*1..1` and refuses `*1..2`.
    probe(&json!({"maxTraversalDepth": 1}), &hop_statement(1)).expect("*1..1");
    assert_refused(
        "maxTraversalDepth 1 hop 2",
        Refusal::Syntax,
        &probe(&json!({"maxTraversalDepth": 1}), &hop_statement(2)),
    );
    // A bound past u32 is no number the key takes.
    assert_refused(
        "maxTraversalDepth u32::MAX + 1",
        Refusal::InvalidOptions,
        &refused(json!({"maxTraversalDepth": u64::from(u32::MAX) + 1})),
    );
    // The pool is positive: 1 byte opens, 0 does not.
    open_with(&json!({"concurrentLogicalWorkspaceLimit": 1})).expect("1 byte opens");
    assert_refused(
        "concurrentLogicalWorkspaceLimit 0",
        Refusal::SemanticAtOpen,
        &refused(json!({"concurrentLogicalWorkspaceLimit": 0})),
    );
    // 0 means no cap for the byte limits, never a 0-byte cap.
    probe(
        &json!({"logicalGraphSizeLimit": 0}),
        &create_string(GRAPH_STRING_LEN),
    )
    .expect("0 is unlimited");
    probe(
        &json!({"expressionMemoryLimit": 0}),
        &format!("RETURN size(range(1, {RANGE_SLOTS})) AS s"),
    )
    .expect("0 is no cap");
    open_with(&json!({"expressionMemoBudget": 0})).expect("0 turns the memo off");
}

/// `executeScript` runs each statement under the same text cap: a
/// statement of exactly `N` bytes runs, one byte more is its own error
/// envelope. The padding sits inside the statement: the splitter drops
/// trailing blanks, which are no part of it.
#[wasm_bindgen_test]
fn executescript_applies_the_text_cap_to_each_statement() {
    let statement = |bytes: usize| {
        let (head, tail) = ("RETURN 1", " AS x");
        format!(
            "{head}{}{tail}",
            " ".repeat(bytes - head.len() - tail.len())
        )
    };
    let handle = table_handle(&[]);
    let at_n = handle.execute_script(JsString::from(statement(MAX_QUERY_BYTES).as_str()), None);
    assert_eq!(at_n.len(), 1);
    assert!(envelope_of(&at_n[0])["error"].is_null(), "N bytes run");
    let over = handle.execute_script(
        JsString::from(statement(MAX_QUERY_BYTES + 1).as_str()),
        None,
    );
    assert_eq!(
        over.len(),
        1,
        "the refusal ends the script with one envelope"
    );
    let refused = outcome(&envelope_of(&over[0]));
    judge("executeScript text bytes", &SYNTAX, |r| r.matches(&refused));
}
