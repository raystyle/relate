//! Filter-first plan visibility (ADR-0894): EXPLAIN marks an eligible
//! filtered vector `SEARCH` with `filter-first: eligible` in the MATCH
//! operator's details — the static half of ADR-0892 §6's engagement gate,
//! never a claim about the run — and PROFILE's `VectorScanFilterFirst`
//! counter reports whether the pre-filter actually served the statement:
//! `1` on an engagement, `0` beside the nonzero `VectorScanValue` of a
//! decline (the engagement bound, pending writes, a non-qualifying
//! filter — the engine switch's off arm is the standalone
//! `vector_filter_first_switch` binary's, the switch being
//! process-wide).

use relate::Value;
use relate_model::wire::plan_keys;

use crate::common;

const DIM: usize = 4;

/// The one store every test here searches: a `NONE`-quantized exact index
/// (no companion path can answer) over 20 carriers of `label`, each with a
/// two-valued `grp` and the row's index as `id`, both `WITH`-declared.
fn store(label: &str) -> relate::Connection {
    let mut c = common::fixtures::connection();
    c.query(&format!(
        "CREATE VECTOR INDEX idx_{label} FOR (n:{label}) ON (n.emb) \
         WITH [n.grp, n.id] \
         OPTIONS {{indexConfig: {{`vector.dimensions`: {DIM}, \
         `vector.similarity_function`: 'cosine', `vector.quantization.type`: 'none'}}}}"
    ))
    .unwrap();
    c.query(&format!(
        "UNWIND range(0, 19) AS i CREATE (:{label} {{id: i, grp: i % 2, \
         emb: vector([toFloat(i % 5) / 4.0, 0.5, toFloat(i % 3) / 2.0, 0.25], {DIM}, FLOAT32)}})"
    ))
    .unwrap();
    c
}

/// The one SEARCH statement skeleton: `mode` is `EXPLAIN` or `PROFILE`,
/// `filter` the optional post-`FOR` predicate.
fn statement(mode: &str, label: &str, filter: &str) -> String {
    format!(
        "{mode} MATCH (n:{label}) SEARCH n IN (VECTOR INDEX idx_{label} \
         FOR $q{filter} LIMIT 5) SCORE AS s RETURN n.id AS id, s"
    )
}

fn query_params() -> std::collections::BTreeMap<String, Value> {
    common::values::params(&[("q", common::values::floats(&[1.0, 0.5, 0.0, 0.25]))])
}

/// The one SEARCH-carrying node of an explained plan.
fn search_node(result: &relate::QueryResult) -> &relate::PlanNode {
    common::plan::find_node_where(common::plan::plan(result), |n| {
        n.details.contains(", SEARCH")
    })
    .expect("the plan carries a SEARCH operator")
}

/// The marker probe: the SEARCH operator's details carry
/// `filter-first: eligible`.
fn marked(result: &relate::QueryResult) -> bool {
    search_node(result)
        .details
        .contains("filter-first: eligible")
}

/// The spelling perturbations of one filtered search — a literal
/// right-hand side, a `$param` binding, the reversed operand order, and an
/// AND of two properties — all carry the one eligibility marker on the one
/// operator (the where-blind naming precedent: the marker is a detail,
/// never an operator rename).
#[test]
fn the_eligible_spellings_all_carry_the_marker() {
    let label = "FfPlanMarkDoc";
    let mut c = store(label);
    let spellings = [
        " WHERE n.grp = 1",
        " WHERE n.grp = $g",
        " WHERE $g = n.grp",
        " WHERE n.grp = $g AND n.id >= 0",
    ];
    let mut operator: Option<String> = None;
    for filter in spellings {
        let result = c.query(&statement("EXPLAIN", label, filter)).unwrap();
        assert!(marked(&result), "eligible: {filter}");
        common::plan::assert_one_operator(&mut operator, search_node(&result));
    }
}

/// The statically ineligible shapes carry no marker: an unfiltered search
/// (nothing to pre-filter), an identity filter (the entity-set form has no
/// property conjunct), a multi-label index (no single-label population),
/// and a relationship index (no node pre-filter).
#[test]
fn the_ineligible_shapes_carry_no_marker() {
    let label = "FfPlanDeclineDoc";
    let mut c = store(label);

    // Unfiltered: the exact sweep has no pre-filter to engage.
    let result = c.query(&statement("EXPLAIN", label, "")).unwrap();
    assert!(!marked(&result), "unfiltered");

    // The identity filter: `n IN <expr>` matches on candidate identity.
    let result = c
        .query(&statement("EXPLAIN", label, " WHERE n IN $entities"))
        .unwrap();
    assert!(!marked(&result), "identity filter");

    // A multi-label index carries no single-label population.
    c.query(
        "CREATE VECTOR INDEX idx_FfPlanMulti FOR (n:FfPlanMultiA|FfPlanMultiB) ON (n.emb) \
         WITH [n.grp] OPTIONS {indexConfig: {`vector.dimensions`: 4, \
         `vector.similarity_function`: 'cosine', `vector.quantization.type`: 'none'}}",
    )
    .unwrap();
    let result = c
        .query(
            "EXPLAIN MATCH (n:FfPlanMultiA|FfPlanMultiB) SEARCH n IN \
             (VECTOR INDEX idx_FfPlanMulti FOR $q WHERE n.grp = 1 LIMIT 5) \
             SCORE AS s RETURN n",
        )
        .unwrap();
    assert!(!marked(&result), "multi-label index");

    // A relationship index has no node pre-filter.
    c.query(
        "CREATE VECTOR INDEX idx_FfPlanRel FOR ()-[r:FFPLANREL]->() ON (r.emb) WITH [r.grp] \
         OPTIONS {indexConfig: {`vector.dimensions`: 4, \
         `vector.similarity_function`: 'cosine', `vector.quantization.type`: 'none'}}",
    )
    .unwrap();
    let result = c
        .query(
            "EXPLAIN MATCH ()-[r:FFPLANREL]->() SEARCH r IN \
             (VECTOR INDEX idx_FfPlanRel FOR $q WHERE r.grp = 1 LIMIT 5) \
             SCORE AS s RETURN r",
        )
        .unwrap();
    assert!(!marked(&result), "relationship index");
}

/// The marker follows the engine switch's plan-time half indirectly: the
/// PROFILE reports the runtime engagement: an eligible filtered search
/// counts `filter_first: 1` beside the exact sweep's `value_scan: 1`, and
/// the wire names the count on the scanning operator. The engine switch's
/// off arm lives in the standalone `vector_filter_first_switch` binary —
/// the switch is process-wide and read per search, so a merged test would
/// race every sibling filtered search.
#[test]
fn profile_reports_the_engagement() {
    let label = "FfPlanEngagedDoc";
    let mut c = store(label);
    // `n.id = 7` retains 1 of 20 — under the engagement bound, unlike the
    // 10-of-20 `grp` equality (f*·N ≈ 5.4 at this dimension).
    let result = c
        .query_with_params(
            &statement("PROFILE", label, " WHERE n.id = 7"),
            query_params(),
        )
        .unwrap();
    assert_eq!(
        common::plan::vector_scans(&result),
        relate::VectorScanCounters {
            value_scan: 1,
            filter_first: 1,
            ..Default::default()
        }
    );
    let node = common::plan::vector_scanning_node(&result);
    assert_eq!(
        common::plan::wire_arg(node, plan_keys::VECTOR_SCAN_FILTER_FIRST),
        Some(Value::Int(1)),
        "the wire group names the engagement"
    );
    assert_eq!(
        common::plan::plan_wire_vector_scan(&result),
        serde_json::json!({"value_scan": 1, "companion": 0, "filter_first": 1}),
        "the relate.plan/v1 document carries the engagement"
    );
}

/// The runtime declines report `filter_first: 0` beside the exact sweep:
/// the engagement bound (a postings-served list past `f* · N`), pending
/// writes in the view, and a non-qualifying identity filter all stay
/// score-first — and the counter says so. The engine switch's off arm is
/// the standalone switch binary's case.
#[test]
fn profile_reports_the_declines() {
    let label = "FfPlanDeclinedDoc";
    let mut c = store(label);
    // The selective equality (1 of 20 retained) — eligible and inside the
    // engagement bound, so each decline below names its own reason.
    let filtered = statement("PROFILE", label, " WHERE n.id = 7");
    let declined = relate::VectorScanCounters {
        value_scan: 1,
        ..Default::default()
    };

    // The engagement bound: the `grp` equality's postings serve 10 of 20
    // ids, past f*·N ≈ 5.4 at this dimension — scoring the whole label
    // directly is cheaper.
    let result = c
        .query_with_params(
            &statement("PROFILE", label, " WHERE n.grp = 1"),
            query_params(),
        )
        .unwrap();
    assert_eq!(
        common::plan::vector_scans(&result),
        declined,
        "the engagement bound declines"
    );

    // Pending writes in the view: the overlay-correct score-first path is
    // the only one that sees uncommitted state.
    c.begin().unwrap();
    c.query("CREATE (:FfPlanScratch)").unwrap();
    let result = c.query_with_params(&filtered, query_params()).unwrap();
    c.rollback().unwrap();
    assert_eq!(
        common::plan::vector_scans(&result),
        declined,
        "pending writes decline"
    );

    // A non-qualifying filter: the identity form has no property conjunct.
    let result = c
        .query_with_params(&statement("PROFILE", label, " WHERE n IN $entities"), {
            let mut p = query_params();
            p.insert("entities".into(), Value::List(Vec::new().into()));
            p
        })
        .unwrap();
    assert_eq!(
        common::plan::vector_scans(&result),
        declined,
        "the identity filter declines"
    );
    let node = common::plan::vector_scanning_node(&result);
    assert_eq!(
        common::plan::wire_arg(node, plan_keys::VECTOR_SCAN_FILTER_FIRST),
        Some(Value::Int(0)),
        "a decline names the zero, the group's every-path rule"
    );
}
