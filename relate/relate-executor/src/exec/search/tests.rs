use super::*;
use crate::exec::test_support::{
    compact_path_pattern, exec_autocommit, exec_cypher, named_node, named_rel, path_pattern,
    profiled, try_exec_cypher,
};
use crate::graph::Graph;
use crate::metrics::KernelRung;
use relate_core::CapacityKind;
use relate_ir::PatternElement;

/// The binding kind comes from the canonical pattern walk, so both the
/// compact view and the elements sequence resolve the same name, and a
/// name no node/relationship binds (a path name) is `None`.
#[test]
fn binding_kind_reads_the_canonical_pattern_walk() {
    let compact = compact_path_pattern(vec![named_node("n")], vec![named_rel("r")]);
    assert_eq!(
        path_pattern_binding_kind(std::slice::from_ref(&compact), "n"),
        Some(EntityKind::Node)
    );
    assert_eq!(
        path_pattern_binding_kind(std::slice::from_ref(&compact), "r"),
        Some(EntityKind::Relationship)
    );
    assert_eq!(
        path_pattern_binding_kind(std::slice::from_ref(&compact), "p"),
        None
    );
    let elements = path_pattern(vec![
        PatternElement::Node(named_node("n")),
        PatternElement::Relationship(named_rel("r")),
    ]);
    assert_eq!(
        path_pattern_binding_kind(&[elements], "r"),
        Some(EntityKind::Relationship)
    );
}

/// F-2-5: an unbound binding name and a kind mismatch are distinct
/// rejections, not one folded message.
#[test]
fn check_binding_kind_separates_mismatch_from_unbound() {
    assert!(check_binding_kind(Some(EntityKind::Node), EntityKind::Node).is_ok());
    let mismatch =
        check_binding_kind(Some(EntityKind::Relationship), EntityKind::Node).unwrap_err();
    assert!(
        mismatch.to_string().contains("does not match index"),
        "{mismatch}"
    );
    let unbound = check_binding_kind(None, EntityKind::Node).unwrap_err();
    assert!(
        unbound
            .to_string()
            .contains("must be bound as a node or relationship"),
        "{unbound}"
    );
}

/// F-2-4: one score-attachment policy, including the OPTIONAL null row
/// and the unnamed-score case.
#[test]
fn attach_score_writes_only_a_named_score_column() {
    let mut unnamed = Row::new();
    attach_score(&mut unnamed, None, Value::Float(1.0));
    assert!(unnamed.get("score").is_none());

    let mut scored = Row::new();
    attach_score(
        &mut scored,
        Some(&SmallName::from_name("score")),
        Value::Float(1.0),
    );
    assert_eq!(scored.get("score"), Some(&Value::Float(1.0)));

    let mut nulled = Row::new();
    attach_score(
        &mut nulled,
        Some(&SmallName::from_name("score")),
        Value::Null,
    );
    assert_eq!(nulled.get("score"), Some(&Value::Null));
}

/// Eight `Person`s with two-dimension embeddings indexed by `vidx`: a
/// four-entry SEARCH window has four candidates for every driving row.
/// The index is NONE-quantized so the binary companion (on by default,
/// ADR-0424) stays off: these tests pin the exact scan's reads, not the
/// prune path.
fn vector_index_graph() -> Graph {
    let g = Graph::default();
    exec_autocommit(
        &g,
        "CREATE VECTOR INDEX vidx FOR (p:Person) ON p.embed \
         OPTIONS {indexConfig: {`vector.quantization.type`: 'NONE'}}",
    )
    .unwrap();
    g.begin_write().unwrap();
    for i in 0..8 {
        g.create_node(
            vec!["Person".into()],
            BTreeMap::from([
                ("name".into(), Value::String(format!("p{i}").into())),
                (
                    "embed".into(),
                    Value::List(vec![Value::Float(1.0), Value::Float(i as f64)].into()),
                ),
            ]),
        )
        .unwrap();
    }
    g.commit_write();
    g
}

/// The driving-table statement: `driving` rows each SEARCHing a
/// four-entry window, with `tail` as the consumer.
fn search_over_driving(driving: usize, tail: &str) -> String {
    format!(
        "UNWIND range(1, {driving}) AS i \
         MATCH (p:Person) \
         SEARCH p IN (VECTOR INDEX vidx FOR [1.0, 0.0] LIMIT 4) {tail}"
    )
}

/// ADR-0555/ADR-0660: a SEARCH MATCH feeding a folding consumer emits
/// each matched row as its walk produces it, so the clause holds nothing
/// that grows with the driving row count — 120,000 matched rows pass
/// under a 4 MiB expression cap. The same clause holding its output for a
/// plain `RETURN` is refused at the cap.
#[test]
fn a_search_match_feeding_a_fold_holds_no_rows() {
    const DRIVING: usize = 30_000;
    const CAP: u64 = 4 * 1024 * 1024;
    let mut g = vector_index_graph();
    g.configure_expression_memory_limit(Some(CAP));
    let rows = exec_cypher(&g, &search_over_driving(DRIVING, "RETURN count(*) AS c")).rows;
    assert_eq!(rows[0][0], Value::Int(4 * DRIVING as i64));
    let error = try_exec_cypher(&g, &search_over_driving(DRIVING, "RETURN p.name AS name"))
        .err()
        .expect("the materializing form must be refused at the cap");
    assert!(
        matches!(
            error,
            Error::Capacity {
                kind: CapacityKind::Expression,
                ..
            }
        ),
        "{error}"
    );
}

/// PROFILE keeps reporting the SEARCH clause's own facts when its rows
/// stream: the walker rung that served it, the store reads its
/// per-candidate walks made, and the rows it emitted into the fold (a
/// streamed clause holds nothing).
#[test]
fn a_streamed_search_match_reports_the_walker_and_its_reads() {
    let g = vector_index_graph();
    let records = profiled(&g, &search_over_driving(3, "RETURN count(*) AS c"));
    let record = records
        .iter()
        .find(|record| record.kernel.is_some())
        .expect("the SEARCH MATCH records its rung");
    assert_eq!(record.kernel, Some(KernelRung::Walker));
    // Three driving rows × the four-entry window: one node-store read
    // per candidate the walk examined, and one row emitted per candidate.
    assert_eq!(record.reads.node_reads, 12, "{:?}", record.reads);
    assert_eq!(
        record.rows,
        Some(12),
        "the rows the clause emitted into the fold"
    );
    assert_eq!(record.memory_bytes, 0, "a streamed clause holds nothing");
}

/// Shared assertion for LIMIT-0 pre-fetch behavior (REL8-2128): LIMIT 1
/// reaches the index and rejects the entity-kind mismatch, while LIMIT 0
/// answers empty before the index is read.
fn assert_limit_zero_answers_before_index_read(match_prefix: &str) {
    let g = vector_index_graph();
    exec_autocommit(&g, "CREATE (:Person)-[:KNOWS]->(:Person)").unwrap();
    let search = |limit: u32| {
        format!(
            "{match_prefix} \
             SEARCH r IN (VECTOR INDEX vidx FOR [1.0, 0.0] LIMIT {limit}) \
             RETURN count(*) AS c"
        )
    };
    let rejected = try_exec_cypher(&g, &search(1))
        .err()
        .expect("a LIMIT-1 window reads the index and rejects the kind mismatch");
    assert!(
        rejected.to_string().contains("does not match index"),
        "{rejected}"
    );
    let rows = exec_cypher(&g, &search(0)).rows;
    assert_eq!(rows[0][0], Value::Int(0));
}

/// A pre-bound row's window of one is decided before any fetch: a
/// LIMIT-0 window keeps nothing, so the clause answers empty without
/// reaching the index — the entity-kind rejection a fetch would raise
/// (a relationship binding against a node index) is not reached.
/// Deliberate, ticket-prescribed (REL8-2128); the control shows the
/// same statement with LIMIT 1 does reach the index and is rejected.
#[test]
fn a_pre_bound_limit_zero_window_answers_before_the_index_is_read() {
    assert_limit_zero_answers_before_index_read("MATCH ()-[r:KNOWS]->() WITH r MATCH ()-[r]->()");
}

/// The direct twin of the pre-bound LIMIT-0 test: a LIMIT-0 window
/// ends in the growth loop before any fetch, so the entity-kind
/// rejection a fetch would raise is not reached; LIMIT 1 is the
/// control that reaches the index and is rejected.
#[test]
fn a_direct_limit_zero_window_answers_before_the_index_is_read() {
    assert_limit_zero_answers_before_index_read("MATCH ()-[r:KNOWS]->()");
}

#[test]
fn search_window_paged_and_unbounded_invariants() {
    let paged = SearchWindow::Paged { skip: 2, limit: 3 };
    assert_eq!(paged.skip(), 2);
    assert_eq!(paged.limit(), Some(3));
    assert!(!paged.satisfied(2));
    assert!(paged.satisfied(3));
    assert!(paged.empty_for_one_entity());
    assert!(!paged.has_enough_survivors(4));
    assert!(paged.has_enough_survivors(5));
    assert_eq!(paged.widen_base(), 3);
    assert_eq!(paged.widen_base_with_skip(), 5);

    let zero = SearchWindow::Paged { skip: 0, limit: 0 };
    assert!(zero.satisfied(0));
    assert!(zero.empty_for_one_entity());

    let one = SearchWindow::Paged { skip: 0, limit: 1 };
    assert!(!one.empty_for_one_entity());

    let unbounded = SearchWindow::Unbounded;
    assert_eq!(unbounded.skip(), 0);
    assert_eq!(unbounded.limit(), None);
    assert!(!unbounded.satisfied(usize::MAX));
    assert!(!unbounded.empty_for_one_entity());
    assert!(!unbounded.has_enough_survivors(100));
    assert_eq!(unbounded.widen_base(), 1);
    assert_eq!(unbounded.widen_base_with_skip(), 1);

    let mut top = unbounded.top_window(0, 3);
    top.push(1.0, 10);
    top.push(3.0, 20);
    top.push(2.0, 30);
    assert_eq!(top.into_sorted_rows().len(), 3);
}
