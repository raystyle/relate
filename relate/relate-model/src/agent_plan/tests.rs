use super::*;
use crate::wire::plan_test_fixtures::{plan_seek_wire_node, plan_wire_node};

/// The drift guard (parity rule): every `PlanMetricsWire` field is
/// either a rendered `actual` key or a named presence group, so a
/// metric group added to the wire without a `relate.plan/v1` spelling
/// fails here. The exhaustive destructure refuses to compile on a new
/// field until it is listed; the populated render proves each listed
/// group reaches the document.
#[test]
fn actual_renders_every_metric_group() {
    use crate::wire::{
        PlanExpandIntoWire, PlanHashJoinWire, PlanInTxWire, PlanMemoWire, PlanVectorScanWire,
    };
    let metrics = PlanMetricsWire {
        memo: Some(PlanMemoWire {
            probes: 1,
            ..PlanMemoWire::default()
        }),
        intx: PlanInTxWire {
            batches: 1,
            ..PlanInTxWire::default()
        },
        expand_into: PlanExpandIntoWire {
            probes: 2,
            reversed: 1,
        },
        hash_join: PlanHashJoinWire {
            build_rows: 3,
            probe_rows: 4,
            semi_mask_rejected: 5,
        },
        vector_scan: PlanVectorScanWire {
            value_scan: 7,
            companion: 8,
            filter_first: 6,
        },
        fulltext_scan: crate::wire::PlanFulltextScanWire {
            postings_read: 9,
            docs_scored: 10,
            corpus_warm: 11,
            corpus_cold: 12,
            corpus_rebuilt: 16,
            corpus_statement_built: 17,
            corpus_delta: 19,
            corpus_documents: 18,
            build_enumerate_ns: 1_000_000,
            build_read_tokenize_ns: 2_500_000,
            build_assemble_ns: 500_000,
        },
        combine: crate::wire::PlanCombineWire {
            fused_entries: 13,
            fused_bytes: 14,
            sources: vec![crate::wire::PlanCombineSourceWire {
                source: "1.0".to_string(),
                candidates: 15,
                scan: crate::wire::PlanCombineSourceScan::Fulltext {
                    index: "ft".to_string(),
                    scan: crate::wire::PlanFulltextScanWire {
                        postings_read: 1,
                        docs_scored: 2,
                        corpus_warm: 3,
                        corpus_cold: 4,
                        ..Default::default()
                    },
                },
            }],
        },
        ..PlanMetricsWire::default()
    };
    // Every wire field, named: a new one is a compile error here.
    let PlanMetricsWire {
        rows: _,
        time_ns: _,
        db_hits: _,
        memory_bytes: _,
        expression_built_bytes: _,
        peak_working_set_bytes: _,
        reads: _,
        phases: _,
        start: _,
        kernel: _,
        batched: _,
        zone_skips: _,
        frontier: _,
        frontier_decline: _,
        memo: _,
        intx: _,
        expand_into: _,
        hash_join: _,
        vector_scan: _,
        fulltext_scan: _,
        combine: _,
    } = metrics;
    let actual = actual_json(&metrics, 0, None);
    let mut keys: Vec<&str> = actual
        .as_object()
        .expect("actual is an object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    let mut expected = vec![
        "rows",
        "time_ms",
        "total_time_ms",
        "db_hits",
        "seek_ms",
        "walk_ms",
        "loops",
        "memory_bytes",
        "expression_built_bytes",
        "hops",
        "neighbor_walks",
        "node_reads",
        "batched",
        "zone_skips",
        "frontier",
        "frontier_decline",
        "start",
        "kernel",
        "memo",
        "in_tx",
        "vector_scan",
        "fulltext_scan",
        "combine",
        "expand_into",
        "hash_join",
    ];
    expected.sort_unstable();
    assert_eq!(keys, expected);
    assert_eq!(
        actual["vector_scan"],
        json!({"value_scan": 7, "companion": 8, "filter_first": 6})
    );
    assert_eq!(
        actual["fulltext_scan"],
        json!({
            "postings_read": 9,
            "docs_scored": 10,
            "corpus_warm": 11,
            "corpus_built": 45,
            "corpus_cold": 12,
            "corpus_rebuilt": 16,
            "corpus_statement_built": 17,
            "corpus_delta": 19,
            "corpus_documents": 18,
            "build_enumerate_ms": 1.0,
            "build_read_tokenize_ms": 2.5,
            "build_assemble_ms": 0.5,
        })
    );
    assert_eq!(
        actual["combine"],
        json!({
            "fused_entries": 13,
            "fused_bytes": 14,
            "sources": [{
                "source": "1.0",
                "kind": "fulltext",
                "index": "ft",
                "candidates": 15,
                "fulltext_scan": {
                    "postings_read": 1,
                    "docs_scored": 2,
                    "corpus_warm": 3,
                    "corpus_built": 4,
                    "corpus_cold": 4,
                    "corpus_rebuilt": 0,
                    "corpus_statement_built": 0,
                    "corpus_delta": 0,
                    "corpus_documents": 0,
                    "build_enumerate_ms": 0.0,
                    "build_read_tokenize_ms": 0.0,
                    "build_assemble_ms": 0.0,
                },
            }],
        })
    );
    assert_eq!(actual["expand_into"], json!({"probes": 2, "reversed": 1}));
    assert_eq!(
        actual["hash_join"],
        json!({"build_rows": 3, "probe_rows": 4, "semi_mask_rejected": 5})
    );
    // Presence rule: a node that ran none of the three carries none.
    let bare = actual_json(&PlanMetricsWire::default(), 0, None);
    for key in [
        "vector_scan",
        "fulltext_scan",
        "combine",
        "expand_into",
        "hash_join",
        "memo",
        "in_tx",
    ] {
        assert!(bare.get(key).is_none(), "{key} is presence-only");
    }
}

/// ADR-0930: `corpus_built` stays on the wire as the derived sum of the
/// three build outcomes, and the earlier key set is a subset of the new.
#[test]
fn fulltext_corpus_built_is_the_sum_of_the_three_builds() {
    let scan = crate::wire::PlanFulltextScanWire {
        postings_read: 1,
        docs_scored: 2,
        corpus_warm: 3,
        corpus_cold: 4,
        corpus_rebuilt: 5,
        corpus_statement_built: 6,
        ..Default::default()
    };
    let json = fulltext_scan_json(&scan);
    assert_eq!(json["corpus_built"], 15);
    for key in [
        "postings_read",
        "docs_scored",
        "corpus_warm",
        "corpus_built",
    ] {
        assert!(json.get(key).is_some(), "{key} stays on the wire");
    }
}

/// ADR-0866: an operator whose rows the engine did not count carries its
/// other metrics and a `null` `rows`, never a fabricated number.
#[test]
fn actual_rows_is_null_when_the_engine_did_not_count_them() {
    let mut scan = plan_wire_node("NodeByLabelScan", 1, Some(3_000_000), vec![]);
    crate::wire::plan_test_fixtures::args_mut(&mut scan).shift_remove(crate::wire::plan_keys::ROWS);
    let root = plan_wire_node("ProduceResults", 0, Some(10_000_000), vec![scan]);
    let doc = plan_document(&root, Some("MATCH (n) RETURN n"), &[]);
    let counted = &doc["root"]["actual"];
    assert_eq!(counted["rows"], 1, "a counted operator keeps its rows");
    let uncounted = &doc["root"]["children"][0]["actual"];
    assert!(uncounted["rows"].is_null(), "{uncounted}");
    assert_eq!(uncounted["time_ms"], 3.0, "its other metrics stay measured");
}

#[test]
fn actual_carries_the_subtree_total() {
    let scan = plan_wire_node("NodeByLabelScan", 1, Some(3_000_000), vec![]);
    let root = plan_wire_node("ProduceResults", 0, Some(10_000_000), vec![scan]);
    let doc = plan_document(&root, Some("MATCH (n) RETURN n"), &[]);
    assert_eq!(doc["profiled"], true);
    assert_eq!(
        doc["root"]["actual"]["time_ms"], 10.0,
        "the root's own time renders in milliseconds"
    );
    assert_eq!(
        doc["root"]["actual"]["total_time_ms"], 13.0,
        "the root's total covers itself plus the scan: 10 + 3 = 13 ms"
    );
    let child = &doc["root"]["children"][0];
    assert_eq!(
        child["actual"]["total_time_ms"], 3.0,
        "a leaf's total equals its own time"
    );
    // An unprofiled tree: no actual, no fabricated total.
    let explain = plan_document(
        &plan_wire_node("ProduceResults", 0, None, vec![]),
        Some("RETURN 1"),
        &[],
    );
    assert!(explain["root"]["actual"].is_null());
}

/// The phases and loops (LABS-448): `seek_ms`/`walk_ms` render the
/// phase times beside the kinds they attribute (the kinds stay where
/// they are — the phases add only the time, never a second count),
/// and `loops` names the input clause's rows for consumers that do
/// not walk children (`null` at the root, the seed row).
#[test]
fn actual_carries_the_phase_times_and_loops() {
    let scan = plan_wire_node("NodeByLabelScan", 1, Some(3_000_000), vec![]);
    let root = plan_wire_node("ProduceResults", 0, Some(10_000_000), vec![scan]);
    let doc = plan_document(&root, Some("MATCH (n) RETURN n"), &[]);
    // The fixture emits zero phases: the fields render, always
    // present, zeros rather than absences.
    assert_eq!(doc["root"]["actual"]["seek_ms"], 0.0);
    assert_eq!(doc["root"]["actual"]["walk_ms"], 0.0);
    // The root's loops is its input child's rows (the scan produced
    // one); the scan itself has no input child (the seed row), so its
    // loops is null — the one absence spelling.
    assert_eq!(doc["root"]["actual"]["loops"], 1, "the scan's rows");
    let child = &doc["root"]["children"][0];
    assert!(child["actual"]["loops"].is_null());
}

/// ADR-0654: `actual.memo` is present only where the node carries the
/// group, snake_case with numbers as numbers, `kinds` on the root.
#[test]
fn actual_carries_the_memo_group_only_when_used() {
    use crate::wire::plan_keys;
    let scan = plan_wire_node("NodeByLabelScan", 1, Some(3_000_000), vec![]);
    let mut root = plan_wire_node("ProduceResults", 0, Some(10_000_000), vec![scan]);
    let doc = plan_document(&root, Some("MATCH (n) RETURN n"), &[]);
    assert!(doc["root"]["actual"].get("memo").is_none());
    let args = crate::wire::plan_test_fixtures::args_mut(&mut root);
    for (key, value) in [
        (plan_keys::MEMO_PROBES, 100),
        (plan_keys::MEMO_HITS, 90),
        (plan_keys::MEMO_INSERTS, 10),
        (plan_keys::MEMO_REFUSED, 0),
        (plan_keys::MEMO_BYTES, 1024),
        (plan_keys::MEMO_DISABLED_COUNT, 1),
    ] {
        args.insert(key.to_string(), CypherValue::Int(value));
    }
    args.insert(
        plan_keys::MEMO_KINDS.to_string(),
        CypherValue::List(vec![CypherValue::Str("datetime".into())]),
    );
    let doc = plan_document(&root, Some("MATCH (n) RETURN n"), &[]);
    assert_eq!(
        doc["root"]["actual"]["memo"],
        json!({"probes": 100, "hits": 90, "inserts": 10, "refused": 0,
               "bytes": 1024, "disabled_count": 1, "kinds": ["datetime"]})
    );
    assert!(doc["root"]["children"][0]["actual"].get("memo").is_none());
}

#[test]
fn projects_the_document_shape() {
    let doc = plan_document(
        &plan_wire_node("ProduceResults", 0, None, vec![]),
        Some("RETURN 1"),
        &[],
    );
    assert_eq!(doc["schema"], SCHEMA);
    assert_eq!(doc["profiled"], false);
    assert_eq!(doc["root"]["operator"], "ProduceResults");
    assert_eq!(doc["root"]["identifiers"][0], "name");
    assert!(
        doc["root"]["warnings"].is_array(),
        "warnings always present"
    );
    assert!(doc["root"]["actual"].is_null());
}

/// ADR-0486: the index-seek operators project into the agent document
/// like every other operator — the name, the seek-line details and the
/// seek's own count riding `estimated_rows`, no operator-specific
/// projection anywhere in the document.
#[test]
fn the_seek_operators_project_into_the_document() {
    let seek = plan_seek_wire_node(
        "NodeIndexSeekByRange",
        "RANGE INDEX n:User(age) WHERE age > 5, WHERE filter",
        5,
        1,
    );
    let root = plan_wire_node("ProduceResults", 0, None, vec![seek]);
    let doc = plan_document(&root, Some("MATCH (n:User) WHERE n.age > 5 RETURN n"), &[]);
    let node = &doc["root"]["children"][0];
    assert_eq!(node["operator"], "NodeIndexSeekByRange");
    assert_eq!(
        node["details"],
        "RANGE INDEX n:User(age) WHERE age > 5, WHERE filter"
    );
    assert_eq!(node["estimated_rows"], 5);
    assert!(
        node["actual"].is_null(),
        "an EXPLAIN-shaped seek node carries no metrics"
    );
}

/// Virtual plan operators: a fused seek child projects its parent id
/// and its own measured pair; every real operator reads `null` for
/// both, and the child's `actual` stays `null`.
#[test]
fn a_fused_child_projects_its_parent_and_seek_pair() {
    use crate::wire::plan_test_fixtures::fused_seek_wire_node;

    let child = fused_seek_wire_node(2, 1, 2_000_000, 3);
    let parent = plan_wire_node("NodeIndexSeek", 1, None, vec![child]);
    let doc = plan_document(
        &plan_wire_node("ProduceResults", 0, None, vec![parent]),
        None,
        &[],
    );
    let parent = &doc["root"]["children"][0];
    assert!(parent["fused_into"].is_null());
    assert!(parent["fused_metrics"].is_null());
    let child = &parent["children"][0];
    assert_eq!(child["fused_into"], 1);
    assert_eq!(child["fused_metrics"]["seek_ms"], 2.0);
    assert_eq!(child["fused_metrics"]["node_reads"], 3);
    assert!(child["actual"].is_null());
}

#[test]
fn node_warnings_are_the_canonical_notification_projection() {
    use crate::wire::{notification_keys, notification_to_wire_json, NotificationKind};

    let notification = Notification::new(NotificationKind::CartesianProduct, "no join predicate")
        .with_operator_id(1);
    let tree = plan_wire_node(
        "ProduceResults",
        0,
        None,
        vec![plan_wire_node("CartesianProduct", 1, None, vec![])],
    );
    let doc = plan_document(
        &tree,
        Some("MATCH (a), (b) RETURN a, b"),
        std::slice::from_ref(&notification),
    );

    let warning = &doc["root"]["children"][0]["warnings"][0];
    let mut canonical = notification_to_wire_json(&notification);
    canonical
        .as_object_mut()
        .expect("the canonical notification is an object")
        .remove(notification_keys::OPERATOR_ID);
    assert_eq!(
        *warning, canonical,
        "the node warning is the canonical notification object minus the join key"
    );
    assert!(
        warning.get(notification_keys::OPERATOR_ID).is_none(),
        "the node scopes the operator, so the join key is not repeated"
    );
    assert_eq!(doc["root"]["warnings"], json!([]));
}

#[test]
#[should_panic(expected = "plan wire Id is non-negative")]
fn negative_operator_id_is_a_loud_wire_break() {
    let tree = plan_wire_node("ProduceResults", -1, None, vec![]);
    let _ = plan_document(&tree, Some("RETURN 1"), &[]);
}

#[test]
#[should_panic(expected = "every operator-scoped notification joins exactly one plan node")]
fn an_unjoined_operator_notification_is_a_loud_wire_break() {
    use crate::wire::NotificationKind;

    let notification = Notification::new(NotificationKind::CartesianProduct, "no join predicate")
        .with_operator_id(7);
    let tree = plan_wire_node("ProduceResults", 0, None, vec![]);
    let _ = plan_document(&tree, Some("RETURN 1"), &[notification]);
}

#[test]
fn plan_document_json_preserves_wire_shape_for_all_roles_and_estimates() {
    use crate::wire::plan_keys;
    use crate::wire::plan_test_fixtures::{args_mut, fused_seek_wire_node, map_mut};

    let fused = fused_seek_wire_node(2, 1, 2_000_000, 3);
    let mut body = plan_wire_node("Create", 3, None, vec![]);
    args_mut(&mut body).insert(plan_keys::BODY_OF.to_string(), CypherValue::Int(1));
    let mut seek = plan_seek_wire_node("NodeIndexSeek", "RANGE INDEX n:User(id)", 9, 1);
    args_mut(&mut seek).insert(
        plan_keys::ESTIMATE_PROVENANCE.to_string(),
        CypherValue::Str("statistic".into()),
    );
    map_mut(&mut seek).insert(
        plan_keys::CHILDREN.to_string(),
        CypherValue::List(vec![fused, body]),
    );
    let root = plan_wire_node("ProduceResults", 0, Some(4_000_000), vec![seek]);
    let doc = plan_document(&root, Some("MATCH (n) RETURN n"), &[]);

    assert_eq!(doc["profiled"], true);
    assert!(doc["root"]["estimated_rows"].is_null());
    assert!(doc["root"]["estimate_provenance"].is_null());
    assert!(doc["root"]["fused_into"].is_null());
    assert!(doc["root"]["fused_metrics"].is_null());
    assert!(doc["root"]["body_of"].is_null());
    assert_eq!(doc["root"]["actual"]["time_ms"], 4.0);

    let seek_doc = &doc["root"]["children"][0];
    assert_eq!(seek_doc["estimated_rows"], 9);
    assert_eq!(seek_doc["estimate_provenance"], "statistic");
    assert!(seek_doc["actual"].is_null());
    assert!(seek_doc["fused_into"].is_null());
    assert!(seek_doc["fused_metrics"].is_null());
    assert!(seek_doc["body_of"].is_null());

    let fused_doc = &seek_doc["children"][0];
    assert!(fused_doc["actual"].is_null());
    assert_eq!(fused_doc["fused_into"], 1);
    assert_eq!(
        fused_doc["fused_metrics"],
        json!({"seek_ms": 2.0, "node_reads": 3})
    );
    assert!(fused_doc["body_of"].is_null());

    let body_doc = &seek_doc["children"][1];
    assert!(body_doc["actual"].is_null());
    assert!(body_doc["fused_into"].is_null());
    assert!(body_doc["fused_metrics"].is_null());
    assert_eq!(body_doc["body_of"], 1);
}
