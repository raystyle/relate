//! PROFILE names the path that served a vector SEARCH (ADR-0424): the binary
//! companion, or the exact `Value` sweep it declines to. The answers of the
//! two are identical by design (the companion reranks exactly), so the plan
//! is the one place the choice is observable.
//!
//! The shared integration binary installs the companion's label allow-list,
//! so an unlisted label takes the exact `Value` sweep whatever its
//! quantization. Every exact-only shape — a `NONE` or `SCALAR` index, a view
//! with uncommitted writes, a relationship or multi-label index — reports
//! `value_scan`; a listed `BINARY` index reports `companion`.

use relate::{Connection, Value};
use relate_model::wire::plan_keys;

use crate::common;

fn store(label: &str, quantization: Option<&str>) -> Connection {
    let mut c = common::fixtures::connection();
    c.query(&common::vector::index_ddl(label, quantization))
        .unwrap();
    common::vector::populate(&mut c, label);
    c
}

fn search(label: &str) -> String {
    common::vector::plain_profile_search(label)
}

/// A `NONE`-quantized index has no companion to engage, so the exact `Value`
/// sweep answers it; the removed matrix key is gone from the wire.
#[test]
fn a_none_quantized_search_reports_the_value_scan() {
    let label = "PathNoneQuantDoc";
    let mut c = store(label, Some("NONE"));
    let result = c.query(&search(label)).unwrap();
    assert_eq!(
        common::plan::vector_scans(&result),
        common::vector::value_scan()
    );
    let node = common::plan::vector_scanning_node(&result);
    assert_eq!(
        common::plan::wire_arg(node, plan_keys::VECTOR_SCAN_VALUE),
        Some(Value::Int(1))
    );
    assert_eq!(
        common::plan::wire_arg(node, plan_keys::VECTOR_SCAN_COMPANION),
        Some(Value::Int(0)),
        "the group names every path, a zero included"
    );
    assert!(
        common::plan::wire_arg(node, "VectorScanMatrix").is_none(),
        "the deleted matrix has no wire key"
    );
}

/// A `SCALAR`-quantized index is admission-only (ADR-0424): it stays on the
/// exact `Value` sweep too.
#[test]
fn a_scalar_quantized_search_reports_the_value_scan() {
    let label = "PathScalarQuantDoc";
    let mut c = store(label, Some("SCALAR"));
    let result = c.query(&search(label)).unwrap();
    assert_eq!(
        common::plan::vector_scans(&result),
        common::vector::value_scan()
    );
}

/// The three quantization types land on the same SEARCH operator and report
/// their serving path: `NONE` and `SCALAR` the exact `Value` sweep, `BINARY`
/// (a listed label) the companion.
#[test]
fn quantization_types_share_the_operator_and_name_their_path() {
    common::companion::enable();
    let cases = [
        (
            "PathNoneShapeDoc",
            Some("NONE"),
            common::vector::value_scan(),
        ),
        (
            "PathScalarShapeDoc",
            Some("SCALAR"),
            common::vector::value_scan(),
        ),
        (
            "PathCompanionShapeDoc",
            None,
            common::vector::companion_scan(),
        ),
    ];
    let mut operator: Option<String> = None;
    for (label, quantization, expected) in cases {
        let mut c = store(label, quantization);
        let result = c.query(&search(label)).unwrap();
        assert_eq!(common::plan::vector_scans(&result), expected, "{label}");
        let node = common::plan::vector_scanning_node(&result);
        common::plan::assert_one_operator(&mut operator, node);
    }
}

/// A NONE-quantized index returns exactly the rows the cosine ranking names:
/// a designed corpus with known scores, no cached structure in between.
#[test]
fn a_none_index_returns_exact_results() {
    let mut c = common::fixtures::connection();
    c.query(&common::vector::index_ddl("PathExactDoc", Some("NONE")))
        .unwrap();
    let dim = common::vector::FIXTURE_DIM;
    // Node 0's carrier is the query itself, so it ranks first.
    let query = "[1.0, 0.0, 0.0, 0.0]";
    c.query(&format!(
        "CREATE (:PathExactDoc {{id: 0, emb: vector({query}, {dim}, FLOAT32)}}), \
         (:PathExactDoc {{id: 1, emb: vector([0.5, 0.5, 0.0, 0.0], {dim}, FLOAT32)}}), \
         (:PathExactDoc {{id: 2, emb: vector([0.0, 1.0, 0.0, 0.0], {dim}, FLOAT32)}}), \
         (:PathExactDoc {{id: 3, emb: vector([0.1, 0.9, 0.0, 0.0], {dim}, FLOAT64)}})"
    ))
    .unwrap();
    let statement = format!(
        "PROFILE MATCH (n:PathExactDoc) SEARCH n IN \
         (VECTOR INDEX idx_PathExactDoc FOR {query} LIMIT 2) SCORE AS s \
         RETURN n.id AS id, s"
    );
    let result = c.query(&statement).unwrap();
    let ids = common::rows::first_column_ints(&result);
    // id 0 is parallel to the query; id 1 is the next-best cosine. The
    // FLOAT64 carrier (id 3) is scored by the same exact sweep.
    assert_eq!(ids, vec![0, 1], "the exact cosine ranking");
    assert_eq!(
        common::plan::vector_scans(&result),
        common::vector::value_scan()
    );
}

/// An uncommitted write in the view declines the companion: the same
/// statement is the exact `Value` sweep, with the same rows.
#[test]
fn an_uncommitted_write_in_the_view_reports_the_value_scan() {
    common::companion::enable();
    let label = "PathCompanionPerturbDoc";
    let mut c = store(label, None);
    // The committed control is companion-served.
    assert_eq!(
        common::plan::vector_scans(&c.query(&search(label)).unwrap()),
        common::vector::companion_scan()
    );
    c.begin().unwrap();
    c.query("CREATE (:Scratch)").unwrap();
    let result = c.query(&search(label)).unwrap();
    c.rollback().unwrap();
    assert_eq!(
        common::plan::vector_scans(&result),
        common::vector::value_scan()
    );
}

/// A multi-label index is never companion-served: every scan is the exact
/// `Value` sweep.
#[test]
fn a_multi_label_index_reports_the_value_scan() {
    let mut c = common::fixtures::connection();
    c.query(
        "CREATE VECTOR INDEX idx_multi FOR (n:PathAlpha|PathBeta) ON n.emb \
         OPTIONS {indexConfig: {`vector.dimensions`: 2, `vector.similarity_function`: 'cosine'}}",
    )
    .unwrap();
    c.query(
        "CREATE (:PathAlpha {emb: vector([1.0, 0.0], 2, FLOAT32)}), \
         (:PathBeta {emb: vector([0.5, 0.5], 2, FLOAT32)})",
    )
    .unwrap();
    let result = c
        .query(
            "PROFILE MATCH (n:PathAlpha) SEARCH n IN (VECTOR INDEX idx_multi FOR [1.0, 0.0] \
             LIMIT 2) RETURN n",
        )
        .unwrap();
    // The label-restricted window may widen and scan again; every scan is
    // the exact sweep.
    let counters = common::plan::vector_scans(&result);
    assert_eq!(counters.companion, 0);
    assert!(
        counters.value_scan >= 1,
        "the index scanned: {}",
        counters.value_scan
    );
}

/// A relationship index is never companion-served: the exact `Value` sweep
/// answers it.
#[test]
fn a_relationship_index_reports_the_value_scan() {
    let mut c = common::fixtures::connection();
    c.query(
        "CREATE VECTOR INDEX idx_rel FOR ()-[r:PATHREL]->() ON r.vec \
         OPTIONS {indexConfig: {`vector.dimensions`: 2, `vector.similarity_function`: 'cosine'}}",
    )
    .unwrap();
    c.query(
        "CREATE (:A)-[:PATHREL {vec: vector([1.0, 0.0], 2, FLOAT32)}]->(:B), \
         (:A)-[:PATHREL {vec: vector([0.0, 1.0], 2, FLOAT32)}]->(:B)",
    )
    .unwrap();
    let result = c
        .query(
            "PROFILE MATCH ()-[r:PATHREL]->() SEARCH r IN (VECTOR INDEX idx_rel FOR [1.0, 0.0] \
             LIMIT 2) RETURN r",
        )
        .unwrap();
    assert_eq!(
        common::plan::vector_scans(&result),
        common::vector::value_scan()
    );
}

/// One search's spellings land on one path: the plain form, a `$param` query
/// vector, and the filtered form, each over a NONE index (the exact sweep).
#[test]
fn syntactic_perturbations_of_one_search_report_the_same_path() {
    let label = "PathPerturbDoc";
    let mut c = store(label, Some("NONE"));
    let (spellings, q) = common::vector::search_perturbations(label);
    for statement in &spellings {
        let result = c
            .query_with_params(statement, common::values::params(&[("q", q.clone())]))
            .unwrap();
        assert_eq!(
            common::plan::vector_scans(&result),
            common::vector::value_scan(),
            "{statement}"
        );
    }
}

/// A statement with no vector scan carries no group on any operator.
#[test]
fn a_plan_without_a_vector_scan_emits_no_group() {
    let mut c = common::fixtures::connection();
    c.query("CREATE (:Plain {id: 1})").unwrap();
    let result = c.query("PROFILE MATCH (n:Plain) RETURN n.id").unwrap();
    // The summed relate::VectorScanCounters::default() is the presence rule (the wire emits the
    // group's keys only when a counter holds), and the group's key
    // set is read from its one home: no operator carries any of it.
    assert_eq!(
        common::plan::vector_scans(&result),
        relate::VectorScanCounters::default()
    );
    assert!(
        common::plan::find_node_where(common::plan::plan(&result), |node| {
            plan_keys::VECTOR_SCAN_GROUP_KEYS
                .iter()
                .any(|key| common::plan::wire_arg(node, key).is_some())
        })
        .is_none(),
        "no operator carries the vector-scan group's keys"
    );
}

/// The `relate.plan/v1` document every binding hands out (Python, the C
/// ABI and the clients over it, MCP) carries the same counts under the
/// operator's `actual.vector_scan`, so the path is observable beyond the
/// wire args the CLI, HTTP and Bolt render.
#[test]
fn the_plan_document_names_the_path_under_actual() {
    let mut c = store("PathDocDoc", Some("NONE"));
    let served = c.query(&search("PathDocDoc")).unwrap();
    assert_eq!(
        common::plan::plan_wire_vector_scan(&served),
        serde_json::json!({"value_scan": 1, "companion": 0, "filter_first": 0})
    );

    // A companion-served search names the other path in the same group.
    common::companion::enable();
    let mut c = store("PathCompanionDoc", None);
    let served = c.query(&search("PathCompanionDoc")).unwrap();
    assert_eq!(
        common::plan::plan_wire_vector_scan(&served),
        serde_json::json!({"value_scan": 0, "companion": 1, "filter_first": 0})
    );
}

/// A BINARY-quantized index on a companion-enabled label (the engine switch,
/// ADR-0424) is served by the companion: `companion` counts it, the sweep
/// does not, and the wire names both. The syntactic perturbations of one
/// search (plain, `$param`, filtered) land on the same path, and a view with
/// an uncommitted write declines to the exact `Value` sweep.
#[test]
fn a_companion_search_reports_the_companion_under_perturbations() {
    common::companion::enable();
    let label = "PathCompanionPerturbDoc";
    let mut c = store(label, None);
    let (spellings, q) = common::vector::search_perturbations(label);
    let run = |c: &mut Connection, statement: &str| {
        c.query_with_params(statement, common::values::params(&[("q", q.clone())]))
            .unwrap()
    };
    for statement in &spellings {
        let result = run(&mut c, statement);
        assert_eq!(
            common::plan::vector_scans(&result),
            common::vector::companion_scan(),
            "{statement}"
        );
        let node = common::plan::vector_scanning_node(&result);
        assert_eq!(
            common::plan::wire_arg(node, plan_keys::VECTOR_SCAN_COMPANION),
            Some(Value::Int(1))
        );
        assert_eq!(
            common::plan::wire_arg(node, plan_keys::VECTOR_SCAN_VALUE),
            Some(Value::Int(0))
        );
    }
    c.begin().unwrap();
    c.query("CREATE (:Scratch)").unwrap();
    for statement in &spellings {
        assert_eq!(
            common::plan::vector_scans(&run(&mut c, statement)),
            common::vector::value_scan(),
            "{statement}"
        );
    }
    c.rollback().unwrap();
}
