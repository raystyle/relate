//! The COUNT expression-subquery engine's statement-shape UNION scans
//! (`eval_count_query`): the explicit-vs-omitted RETURN mix, the empty
//! clause list validation refuses (42N45) and — as live 2026.10.2 rules
//! it (REL8-2678) — the distinct-join arm-conclusion judgment, an
//! all-omitted plain-`UNION` body judged arm-by-arm by the 42N71
//! allowed-conclusion list. Both compositions are rejected before
//! the executor ever sees them for parsed text — the parser's COUNT-site
//! check first, then the front's validate battery (`relate-front`'s
//! `validate_count_subquery_union_shapes`, the statically decidable home
//! of the rules); these per-row scans stay as defense-in-depth for
//! callers that bypass validation, raising the identical messages. The
//! `nested_body` admission battery below is the same pattern for the
//! read-only composition rule: the planner's canonical gates refuse
//! every parsed spelling, so hand-built IR is the only caller left, and
//! the seam must answer exactly as the planner does.

use std::collections::BTreeMap;

use relate_core::{Error, Result, Value};
use relate_ir::body_descent_fixtures::body;
use relate_ir::{CallArgs, CallScope, Clause, Expr, MatchMode, Query, YieldItems};
use relate_names::SmallName;

use super::subquery_eval::eval_count_query;
use crate::graph::{Graph, Procedure};
use crate::overlay::ExecGraph;
use crate::row::Row;

/// A COUNT body query with `parts`' clause lists as its UNION branches,
/// joined by `union_all` — the shape the classification scan reads. The
/// queries are built by hand for exactly the reason the scans exist: no
/// product path can produce them anymore (the scans fire before any part
/// runs, so the branch clause lists only need the tails the
/// classification reads).
fn run_count(parts: Vec<Vec<Clause>>, union_all: Vec<bool>) -> Result<Value> {
    let query = Query {
        value_defs: Vec::new(),
        parts: parts
            .into_iter()
            .flat_map(|clauses| body(clauses).parts)
            .collect(),
        union_all,
        next: None,
        authored_alias_calls: Vec::new(),
    };
    let g = Graph::default();
    let view = ExecGraph::read(&g);
    eval_count_query(&view, &Row::new(), &BTreeMap::new(), &query, None)
}

/// The hand-built clause lists the classification scans read — a
/// feeding `MATCH` tail and the allowed void-call tail (REL8-2678's two
/// sides of the 42N71 allowed-conclusion list). The queries are built
/// by hand for exactly the reason the scans exist: no product path can
/// produce them anymore.
fn match_tail() -> Vec<Clause> {
    vec![Clause::Match {
        optional: false,
        match_mode: MatchMode::DifferentRelationships,
        patterns: Vec::new(),
        where_clause: None,
        using_index: Vec::new(),
        using_join: Vec::new(),
        search: None,
    }]
}

/// A single void procedure call `CALL <name>`.
fn void_call(name: &str) -> Vec<Clause> {
    vec![Clause::Call {
        name: SmallName::from(name),
        args: CallArgs::Implicit,
        yield_items: YieldItems::Default,
        optional: false,
        where_clause: None,
        span: Default::default(),
    }]
}

/// [`match_tail`]'s allowed twin: a void `db.awaitIndexes()` call, the
/// unit form that may conclude an arm.
fn void_tail() -> Vec<Clause> {
    void_call("db.awaitIndexes")
}

/// The classification scan still rejects a query whose parts mix an
/// explicit RETURN tail with omitted ones, handed to it directly —
/// defense-in-depth for a caller that bypasses front validation. The
/// message is byte-identical to the one the front battery raises (which
/// the lowering boundary wraps in the same `syntax error:` prefix).
#[test]
fn the_mix_scan_rejects_a_mixed_query_defense_in_depth() {
    let err: Error = run_count(
        vec![
            vec![Clause::Return {
                distinct: false,
                group_by: None,
                items: Vec::new(),
                order: Vec::new(),
                skip: None,
                limit: None,
            }],
            match_tail(),
        ],
        vec![true],
    )
    .expect_err("the mix scan rejects the query");
    assert_eq!(
        err.to_string(),
        "syntax error: DifferentColumnsInUnion: cannot mix explicit and omitted RETURN"
    );
}

/// An empty clause list — or a part-less stage — is refused by the
/// shared nested-body admission every expression-subquery evaluator
/// runs, with validation's own message (42N45): the seam's answer for a
/// hand-built body validation would have refused first, and no fold
/// reaches the part invariant's expect on one.
#[test]
fn an_empty_part_is_refused_as_validation_refuses_it() {
    let err: Error = run_count(vec![match_tail(), Vec::new()], vec![true])
        .expect_err("the empty part is refused");
    assert_eq!(err.to_string(), "syntax error: empty query part");
    // The refusal is the shared admission's, not COUNT's: an EXISTS
    // body with an empty clause list, and a body with no parts at all,
    // meet the same answer.
    let err: Error =
        run_exists(&Graph::default(), Vec::new()).expect_err("the empty EXISTS body is refused");
    assert_eq!(err.to_string(), "syntax error: empty query part");
    let err: Error = run_count(Vec::new(), Vec::new()).expect_err("the part-less body is refused");
    assert_eq!(err.to_string(), "syntax error: empty query part");
}

/// The same seam for the second rule, as live 2026.10.2 rules it
/// (REL8-2678): an all-omitted body whose branches join with a plain
/// `UNION` (not `UNION ALL`) is judged arm-by-arm by the 42N71
/// allowed-conclusion list — a `MATCH` arm is refused naming MATCH, with
/// the message the parser's COUNT-site screen and the front battery
/// raise for parsed text.
#[test]
fn the_conclusion_scan_rejects_a_feeding_arm_defense_in_depth() {
    let err: Error = run_count(vec![match_tail(), match_tail()], vec![false])
        .expect_err("the conclusion scan rejects the feeding arms");
    assert_eq!(
        err.to_string(),
        "syntax error: IncompleteQuery: Query cannot conclude with MATCH (must be a RETURN \
         clause, a FINISH clause, an update clause, a unit subquery call, or a procedure \
         call with no YIELD)"
    );
    // `UNION ALL` joiners are never judged: the same arms answer their
    // driving rows (the vacuous empty pattern passes the seed row
    // through, one per arm).
    assert_eq!(
        run_count(vec![match_tail(), match_tail()], vec![true]),
        Ok(Value::Int(2))
    );
    // The allowed side of the list: a void call concludes an arm (the
    // unit form), and the count is each arm's one unit row.
    assert_eq!(
        run_count(vec![void_tail(), void_tail()], vec![false]),
        Ok(Value::Int(2))
    );
}

/// One hand-built single-part EXISTS body over `clauses` on `graph` —
/// the admission battery's runner. Hand-built for the same reason the
/// classification scans above are: the planner's gates refuse every
/// parsed spelling of these bodies, so no product path can produce them
/// and the executor's seam is the only gate left to pin.
fn run_exists(graph: &Graph, clauses: Vec<Clause>) -> Result<Value> {
    let view = ExecGraph::read(graph);
    super::subquery_eval::eval_exists_query(
        &view,
        &Row::new(),
        &BTreeMap::new(),
        &body(clauses),
        None,
    )
}

/// The `nested_body` admission asks the planner's canonical question —
/// the `FINISH` gate, and `query_contains_write`'s conservative table
/// with nested-body descent and the `call_is_write` registry predicate —
/// so the shapes the seam's old per-clause spelling let past are refused
/// here exactly as validation refuses their parsed spellings, one proof
/// per clause shape below.
///
/// A write nested inside a `CALL { … }` body: the Read-class subquery
/// clause itself passes a per-clause gate; the admission's walk descends
/// into the body and finds the `CREATE`.
#[test]
fn a_nested_write_in_a_call_body_is_refused() {
    let g = Graph::default();
    let nested_write = vec![Clause::CallSubquery {
        query: Box::new(body(vec![Clause::Create {
            patterns: Vec::new(),
            span: Default::default(),
        }])),
        optional: false,
        scope: CallScope::None,
        in_transactions: None,
        origin: relate_ir::CallOrigin::Written,
    }];
    let err: Error =
        run_exists(&g, nested_write).expect_err("a write nested in a CALL body is refused");
    assert_eq!(
        err.to_string(),
        "syntax error: InvalidClauseComposition: writes are not allowed in subquery expressions"
    );
}

/// A `FINISH` body: the planner's own gate, at the seam.
#[test]
fn a_finish_body_is_refused() {
    let g = Graph::default();
    let err: Error = run_exists(&g, vec![Clause::Finish]).expect_err("a FINISH body is refused");
    assert_eq!(
        err.to_string(),
        "syntax error: InvalidClauseComposition: FINISH is not allowed in a subquery expression"
    );
}

/// A `LOAD CSV` body: the conservative table the planner reads counts it
/// (ADR-0332), where the composition table the old seam read did not.
#[test]
fn a_load_csv_body_is_refused() {
    let g = Graph::default();
    let load_csv = vec![Clause::LoadCsv {
        with_headers: false,
        url: Expr::String("file:///probe.csv".to_string()),
        variable: SmallName::from("row"),
        field_terminator: None,
    }];
    let err: Error = run_exists(&g, load_csv).expect_err("a LOAD CSV body is refused");
    assert_eq!(
        err.to_string(),
        "syntax error: InvalidClauseComposition: writes are not allowed in subquery expressions"
    );
}

/// A store-registered procedure call: the registry predicate counts
/// registration alone (the namespace gates' question), where the effect
/// predicate the old seam read saw only built-in flags.
#[test]
fn a_store_registered_call_is_refused() {
    let g = Graph::default();
    g.register_procedure(Procedure {
        name: "probe.rows".to_string(),
        ..Procedure::default()
    });
    let registered_call = void_call("probe.rows");
    let err: Error =
        run_exists(&g, registered_call).expect_err("a store-registered procedure call is refused");
    assert_eq!(
        err.to_string(),
        "syntax error: InvalidClauseComposition: writes are not allowed in subquery expressions"
    );
}

/// The control: a void call — no `YIELD`, no write — is this seam's own
/// unit-row family, and the body keeps its one unit row.
#[test]
fn a_void_call_body_still_runs() {
    assert_eq!(
        run_exists(&Graph::default(), void_tail()),
        Ok(Value::Bool(true))
    );
}
