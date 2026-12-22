//! Tests for the 0-hop range-indexed count fast path (`morsel_agg_zero_hop`).

use std::collections::BTreeMap;

use relate_core::{CancelToken, Value};

use crate::exec::kernels::{take_kernel_engagements, with_kernels_disabled};
use crate::exec::test_support::{
    error_of, exec_autocommit, exec_cypher_on, exec_write, profiled, record_for,
    try_exec_cypher_on, try_exec_cypher_params, write_scratch,
};
use crate::graph::test_support::seed_id_nodes;
use crate::graph::Graph;
use crate::overlay::ExecGraph;
use crate::QueryResult;

fn run_query(g: &Graph, cypher: &str, params: &BTreeMap<String, Value>) -> QueryResult {
    try_exec_cypher_params(g, cypher, params).unwrap()
}

fn count_scalar(g: &Graph, cypher: &str, params: &BTreeMap<String, Value>) -> i64 {
    match &run_query(g, cypher, params).rows[0][0] {
        Value::Int(n) => *n,
        other => panic!("expected Int count, got {other:?}"),
    }
}

#[test]
fn disjunction_dual_label_and_single_label_match_fallback() {
    let g = Graph::default();
    g.begin_write().unwrap();
    seed_id_nodes(&g, &["Person"], [10, 20, 100], &[]);
    seed_id_nodes(&g, &["Post"], [15, 200], &[]);
    seed_id_nodes(&g, &["Person", "Post"], [25, 150], &[]);
    seed_id_nodes(&g, &["Person", "Extra"], [6], &[]);
    seed_id_nodes(&g, &["Post", "Extra"], [7], &[]);
    g.commit_write();
    exec_autocommit(&g, "CREATE RANGE INDEX person_id FOR (n:Person) ON (n.id)").unwrap();
    exec_autocommit(&g, "CREATE RANGE INDEX post_id FOR (n:Post) ON (n.id)").unwrap();

    let cases = [
        "MATCH (n:Person|Post) WHERE n.id < $maxId RETURN count(*) AS n",
        "MATCH (n:Person|Post) WHERE n.id < $maxId RETURN count(n) AS n",
        "MATCH (n:Person) WHERE n.id < $maxId RETURN count(*) AS n",
        "MATCH (n:Post) WHERE n.id <= $maxId RETURN count(*) AS n",
        "MATCH (n:Extra&(Person|Post)) WHERE n.id < $maxId RETURN count(*) AS n",
    ];

    for bound in [0i64, 15, 25, 30, 500] {
        let params = BTreeMap::from([("maxId".into(), Value::Int(bound))]);
        for cypher in cases {
            let _ = take_kernel_engagements();
            let fast = count_scalar(&g, cypher, &params);
            assert_eq!(
                take_kernel_engagements(),
                1,
                "expected fold on {cypher} with maxId={bound}"
            );
            let fallback = with_kernels_disabled(|| count_scalar(&g, cypher, &params));
            assert_eq!(fast, fallback, "mismatch on {cypher} with maxId={bound}");
        }
    }
}

#[test]
fn dual_labeled_node_rejected_by_first_arm_still_counts_in_second_arm() {
    let g = Graph::default();
    g.begin_write().unwrap();
    seed_id_nodes(&g, &["A"], 10..30, &[]);
    seed_id_nodes(&g, &["Shared", "B"], [5], &[]);
    g.commit_write();
    exec_autocommit(&g, "CREATE RANGE INDEX shared_id FOR (n:Shared) ON (n.id)").unwrap();
    exec_autocommit(&g, "CREATE RANGE INDEX a_id FOR (n:A) ON (n.id)").unwrap();
    exec_autocommit(&g, "CREATE RANGE INDEX b_id FOR (n:B) ON (n.id)").unwrap();

    let cypher = "MATCH (n:Shared&(A|B)) WHERE n.id < 40 RETURN count(*) AS n";
    let _ = take_kernel_engagements();
    let fast = count_scalar(&g, cypher, &BTreeMap::new());
    assert_eq!(take_kernel_engagements(), 1);
    assert_eq!(fast, 1);
    let fallback = with_kernels_disabled(|| count_scalar(&g, cypher, &BTreeMap::new()));
    assert_eq!(fast, fallback);
}

#[test]
fn declines_under_active_write_scratch() {
    let g = Graph::default();
    g.begin_write().unwrap();
    seed_id_nodes(&g, &["Person"], [1], &[]);
    g.commit_write();
    exec_autocommit(&g, "CREATE RANGE INDEX person_id FOR (n:Person) ON (n.id)").unwrap();
    exec_autocommit(&g, "CREATE RANGE INDEX post_id FOR (n:Post) ON (n.id)").unwrap();

    let scratch = write_scratch(&g);
    exec_write(&g, &scratch, "CREATE (:Post {id: 2})").unwrap();
    let eg = ExecGraph::write(&g, &scratch);
    let _ = take_kernel_engagements();
    let res = exec_cypher_on(
        &eg,
        "MATCH (n:Person|Post) WHERE n.id < 10 RETURN count(*) AS n",
    );
    assert_eq!(take_kernel_engagements(), 0);
    assert_eq!(res.rows[0][0], Value::Int(2));
}

#[test]
fn cancelled_token_stops_range_count_walk() {
    let g = Graph::default();
    g.begin_write().unwrap();
    seed_id_nodes(&g, &["Person"], 0..2048, &[]);
    g.commit_write();
    exec_autocommit(&g, "CREATE RANGE INDEX person_id FOR (n:Person) ON (n.id)").unwrap();

    // Keep the window under ADR-0493's 25% crossover (400 / 2048 = 19.5%) and
    // verify the uncancelled query engages the range-count fold first.
    let cypher = "MATCH (n:Person) WHERE n.id < 400 RETURN count(*) AS n";
    let _ = take_kernel_engagements();
    assert_eq!(count_scalar(&g, cypher, &BTreeMap::new()), 400);
    assert_eq!(take_kernel_engagements(), 1);

    let token = CancelToken::new();
    token.cancel();
    let eg = ExecGraph::read(&g).with_cancel(Some(&token));
    let err = error_of(try_exec_cypher_on(&eg, cypher));
    assert!(
        err.contains("query cancelled"),
        "expected cancellation error, got {err}"
    );
}

#[test]
fn broad_window_above_crossover_declines_to_streaming_pipeline() {
    let g = Graph::default();
    g.begin_write().unwrap();
    seed_id_nodes(&g, &["Person"], 0..500, &[]);
    g.commit_write();
    exec_autocommit(&g, "CREATE RANGE INDEX person_id FOR (n:Person) ON (n.id)").unwrap();

    let _ = take_kernel_engagements();
    let count = count_scalar(
        &g,
        "MATCH (n:Person) WHERE n.id >= 0 RETURN count(*) AS n",
        &BTreeMap::new(),
    );
    assert_eq!(
        take_kernel_engagements(),
        0,
        "broad window above ADR-0493 crossover must decline to streaming pipeline"
    );
    assert_eq!(count, 500);
}

#[test]
fn parallel_zero_hop_grouped_pokec_q03_q10_and_multi_agg_parity() {
    use crate::exec::test_support::Builder;

    let b = Builder::new();
    // 5,000 :User nodes (> parallel threshold) with gender, registration, age, and NULLs.
    for i in 0..5_000 {
        let gender = match i % 5 {
            0 => Value::Null,
            1 | 2 => Value::Int(0),
            _ => Value::Int(1),
        };
        let reg = match i % 4 {
            0 => Value::Null,
            1 => Value::String("2008-03-14".into()),
            2 => Value::String("2009-11-01".into()),
            _ => Value::String("2010-05-22".into()),
        };
        let age = if i % 7 == 0 {
            Value::Null
        } else {
            Value::Int((i % 60) as i64)
        };
        b.prop_node(
            &format!("u{i}"),
            &["User"],
            &[("gender", gender), ("registration", reg), ("age", age)],
        );
    }
    let g = b.done();

    let queries = [
        // Pokec q03: NodeProp key + NodeBytecode IS NOT NULL filter + count(*)
        "MATCH (u:User) WHERE u.gender IS NOT NULL \
         RETURN u.gender AS gender, count(*) AS users ORDER BY gender",
        // Pokec q10: Expr key (substring) + NodeBytecode IS NOT NULL filter + count(*)
        "MATCH (u:User) WHERE u.registration IS NOT NULL \
         RETURN substring(u.registration, 0, 4) AS year, count(*) AS users ORDER BY year",
        // Multi-key + NULL group + sum/avg/min/max/count
        "MATCH (u:User) \
         RETURN u.gender AS g, substring(u.registration, 0, 4) AS y, \
                count(*) AS c, count(u.age) AS ca, sum(u.age) AS sa, \
                avg(u.age) AS aa, min(u.age) AS mina, max(u.age) AS maxa \
         ORDER BY g, y",
        // Ungrouped non-count aggregates
        "MATCH (u:User) WHERE u.age IS NOT NULL \
         RETURN count(*) AS c, sum(u.age) AS s, min(u.age) AS lo, max(u.age) AS hi",
    ];

    for q in queries {
        let serial = relate_core::with_query_threads(1, || run_query(&g, q, &BTreeMap::new()));
        let parallel = crate::exec::parallel_budget::with_min_parallel_work_units(1, || {
            relate_core::with_query_threads(4, || run_query(&g, q, &BTreeMap::new()))
        });
        assert_eq!(
            parallel.rows, serial.rows,
            "serial vs parallel mismatch on: {q}"
        );
    }

    // Verify exact Pokec q03 counts: 5000 nodes -> 1000 NULL, 2000 gender=0, 2000 gender=1.
    let q03 = crate::exec::parallel_budget::with_min_parallel_work_units(1, || {
        relate_core::with_query_threads(4, || run_query(&g, queries[0], &BTreeMap::new()))
    });
    assert_eq!(
        q03.rows,
        vec![
            vec![Value::Int(0), Value::Int(2000)],
            vec![Value::Int(1), Value::Int(2000)],
        ]
    );

    // Verify exact Pokec q10 counts: 5000 nodes -> 1250 each for 2008, 2009, 2010.
    let q10 = crate::exec::parallel_budget::with_min_parallel_work_units(1, || {
        relate_core::with_query_threads(4, || run_query(&g, queries[1], &BTreeMap::new()))
    });
    assert_eq!(
        q10.rows,
        vec![
            vec![Value::String("2008".into()), Value::Int(1250)],
            vec![Value::String("2009".into()), Value::Int(1250)],
            vec![Value::String("2010".into()), Value::Int(1250)],
        ]
    );

    // Verify cancellation stops parallel grouped scan cleanly.
    let token = CancelToken::new();
    token.cancel();
    let eg = ExecGraph::read(&g).with_cancel(Some(&token));
    let err = crate::exec::parallel_budget::with_min_parallel_work_units(1, || {
        relate_core::with_query_threads(4, || error_of(try_exec_cypher_on(&eg, queries[0])))
    });
    assert!(
        err.contains("query cancelled"),
        "expected cancellation error, got {err}"
    );
}

#[test]
fn zero_hop_cartesian_count_matches_walker_across_labels_filters_and_with_elision() {
    let g = Graph::default();
    g.begin_write().unwrap();
    // 60 nodes covering single-label, multi-label (:Prompt:Hot), disjunction
    // (:File|:Run), unlabeled, and numeric/string properties.
    for i in 0..60i64 {
        let labels: &[&str] = match i % 6 {
            0 => &["Prompt", "Hot"],
            1 => &["Prompt"],
            2 => &["File", "Hot"],
            3 => &["File"],
            4 => &["Run"],
            _ => &[],
        };
        g.create_node(
            labels.iter().map(|s| (*s).to_string()).collect(),
            BTreeMap::from([
                ("id".to_string(), Value::Int(i)),
                ("score".to_string(), Value::Int(i % 10)),
            ]),
        )
        .unwrap();
    }
    g.commit_write();

    let queries = [
        // Exact pairx-count and pairx-with shapes (unfiltered :Prompt x all-nodes).
        "MATCH (p:Prompt), (n) WHERE n <> p RETURN count(*) AS pairs",
        "MATCH (p:Prompt), (n) WHERE n <> p WITH p, n RETURN count(*) AS pairs",
        "MATCH (p:Prompt), (n) WHERE p <> n RETURN count(p) AS pairs",
        "MATCH (p:Prompt), (n) WHERE n <> p RETURN count(n) AS pairs",
        "MATCH (n), (p:Prompt) WHERE n <> p RETURN count(*) AS pairs",
        // Pure Cartesian (no cross predicate) and equality.
        "MATCH (p:Prompt), (n) RETURN count(*) AS pairs",
        "MATCH (p:Prompt), (n) WHERE p = n RETURN count(*) AS pairs",
        "MATCH (p:Prompt), (n) WHERE p = n AND p <> n RETURN count(*) AS pairs",
        // Multi-label (:Prompt:Hot), label disjunction (:Prompt|File), negation (:!Run).
        "MATCH (a:Prompt:Hot), (b:Hot) WHERE a <> b RETURN count(*) AS pairs",
        "MATCH (a:Prompt:Hot), (b:File:Hot) WHERE a <> b RETURN count(*) AS pairs",
        "MATCH (a:Prompt:Hot), (b) WHERE a <> b RETURN count(*) AS pairs",
        "MATCH (a:Prompt|File), (b:Hot|Run) WHERE a <> b RETURN count(*) AS pairs",
        "MATCH (a:Prompt|File), (b:Hot|Run) WHERE a = b RETURN count(*) AS pairs",
        "MATCH (a:!Run), (b:Hot) WHERE a <> b RETURN count(*) AS pairs",
        // Filtered on both sides (NodeBytecode + intersection).
        "MATCH (a:Prompt), (b:Hot) WHERE a.score >= 3 AND b.score <= 6 AND a <> b RETURN count(*) AS pairs",
        "MATCH (a:Prompt), (b:Hot) WHERE a.score >= 3 AND b.score <= 6 AND a = b RETURN count(*) AS pairs",
        "MATCH (a:Prompt {score: 0}), (b:Hot) WHERE a <> b WITH a, b RETURN count(*) AS pairs",
        // Empty side and outer-only predicate.
        "MATCH (a:Missing), (b) WHERE a <> b RETURN count(*) AS pairs",
        "MATCH (a:Prompt), (b:Hot) WHERE 1 = 2 AND a <> b RETURN count(*) AS pairs",
        "MATCH (a:Prompt), (b:Hot) WHERE 1 = 1 AND a <> b RETURN count(*) AS pairs",
    ];

    let empty = BTreeMap::new();
    for query in queries {
        let baseline = with_kernels_disabled(|| run_query(&g, query, &empty));
        let _ = take_kernel_engagements();
        let fast = run_query(&g, query, &empty);
        let engaged = take_kernel_engagements();
        assert_eq!(
            fast.rows, baseline.rows,
            "zero-hop Cartesian count mismatch for: {query}"
        );
        assert!(
            engaged > 0,
            "expected zero-hop Cartesian count fast path to engage for: {query}"
        );
    }

    // Verify MVCC write overlay (created + deleted nodes) stays exact.
    let scratch = write_scratch(&g);
    let overlay = ExecGraph::write(&g, &scratch);
    let added = overlay
        .create_node(
            vec!["Prompt".to_string(), "Hot".to_string()],
            BTreeMap::from([
                ("id".to_string(), Value::Int(999)),
                ("score".to_string(), Value::Int(5)),
            ]),
        )
        .unwrap();
    overlay.delete_node(0, true);
    assert!(added > 0);
    for query in [
        "MATCH (p:Prompt), (n) WHERE n <> p RETURN count(*) AS pairs",
        "MATCH (p:Prompt), (n) WHERE n <> p WITH p, n RETURN count(*) AS pairs",
        "MATCH (a:Prompt:Hot), (b:Hot) WHERE a <> b RETURN count(*) AS pairs",
    ] {
        let baseline = with_kernels_disabled(|| exec_cypher_on(&overlay, query));
        let _ = take_kernel_engagements();
        let fast = exec_cypher_on(&overlay, query);
        let engaged = take_kernel_engagements();
        assert_eq!(
            fast.rows, baseline.rows,
            "MVCC overlay mismatch for: {query}"
        );
        assert!(
            engaged > 0,
            "expected engagement under overlay for: {query}"
        );
    }
}

#[test]
fn zero_hop_cartesian_count_5258_scale_and_profile_shape() {
    let g = Graph::default();
    g.begin_write().unwrap();
    // 5,258 nodes (500 :Prompt, half also :Hot, rest :File/:Run) mirroring
    // sqlite-gate's pairx-count-5258 / pairx-with-5258 graph scale.
    for i in 0..5258i64 {
        let labels: Vec<String> = if i < 250 {
            vec!["Prompt".into(), "Hot".into()]
        } else if i < 500 {
            vec!["Prompt".into()]
        } else if i % 2 == 0 {
            vec!["File".into(), "Hot".into()]
        } else {
            vec!["Run".into()]
        };
        g.create_node(
            labels,
            BTreeMap::from([("score".to_string(), Value::Int(i % 100))]),
        )
        .unwrap();
    }
    g.commit_write();

    let mut a_count = 0i64;
    let mut b_count = 0i64;
    let mut ab_overlap = 0i64;
    for i in 0..5258i64 {
        let score = i % 100;
        let is_prompt_hot = i < 250;
        let is_hot = i < 250 || (i >= 500 && i % 2 == 0);
        let in_a = is_prompt_hot && score < 50;
        let in_b = is_hot && score >= 25;
        if in_a {
            a_count += 1;
        }
        if in_b {
            b_count += 1;
        }
        if in_a && in_b {
            ab_overlap += 1;
        }
    }
    let expected_filtered = a_count * b_count - ab_overlap;

    let empty = BTreeMap::new();
    for (name, query, expected, max_db_hits) in [
        (
            "pairx-count-5258",
            "MATCH (p:Prompt), (n) WHERE n <> p RETURN count(*) AS pairs",
            500i64 * 5257,
            100u64,
        ),
        (
            "pairx-with-5258",
            "MATCH (p:Prompt), (n) WHERE n <> p WITH p, n RETURN count(*) AS pairs",
            500i64 * 5257,
            100u64,
        ),
        (
            "filtered-multilabel-5258",
            "MATCH (a:Prompt:Hot), (b:Hot) WHERE a.score < 50 AND b.score >= 25 AND a <> b RETURN count(*) AS pairs",
            expected_filtered,
            20_000u64,
        ),
    ] {
        let _ = take_kernel_engagements();
        let res = run_query(&g, query, &empty);
        let engaged = take_kernel_engagements();
        assert!(engaged > 0, "{name} must engage Cartesian count fold");
        assert_eq!(res.rows[0][0], Value::Int(expected), "{name}");
        // PROFILE must report O(1) / O(|A| + |B|) db_hits, never O(|A| * |B|) (~2.6M).
        let records = profiled(&g, query);
        let db_hits: u64 = records
            .iter()
            .map(|r| r.reads.hops + r.reads.neighbor_walks + r.reads.node_reads)
            .sum();
        assert!(
            db_hits <= max_db_hits,
            "{name}: expected db_hits <= {max_db_hits}, got {db_hits}"
        );
    }
}

/// #1580: the parallel grouped and non-count ungrouped 0-hop fold reports the
/// rows the head `MATCH` matched (the lanes' surviving rows, merged), not the
/// one folded row per group the aggregation returns.
#[test]
fn parallel_grouped_zero_hop_fold_reports_the_matched_rows() {
    let g = Graph::default();
    exec_autocommit(
        &g,
        "UNWIND range(1, 400) AS i CREATE (:User {age: i % 90, grp: i % 4})",
    )
    .unwrap();
    let matched = u64::try_from(count_scalar(
        &g,
        "MATCH (u:User) WHERE u.age < 50 RETURN count(u) AS n",
        &BTreeMap::new(),
    ))
    .unwrap();
    assert!(matched > 4, "the fixture must match more rows than groups");
    for (query, aggregated) in [
        (
            "MATCH (u:User) WHERE u.age < 50 RETURN u.grp AS g, count(*) AS c",
            4,
        ),
        ("MATCH (u:User) WHERE u.age < 50 RETURN sum(u.age) AS s", 1),
    ] {
        let records = crate::exec::parallel_budget::with_min_parallel_work_units(1, || {
            relate_core::with_query_threads(4, || profiled(&g, query))
        });
        assert_eq!(
            record_for(&records, 0).rows,
            Some(matched),
            "the MATCH reports the rows it matched: {query}"
        );
        assert_eq!(
            record_for(&records, 1).rows,
            Some(aggregated),
            "the folded RETURN reports its output rows: {query}"
        );
    }
}

/// Seed one write batch of `rows` (`(labels, ids)` pairs), create the
/// `indexes` DDL, reset the engagement counter, and run `cypher` both
/// fast and kernels-disabled — the staging the plain count-fold pins
/// share (the file's other staged tests need their own variants:
/// cancellation tokens, active write scratch, crossover windows,
/// profile shapes). Returns the fast run's engagement count beside its
/// answer; the fallback equality is asserted here.
fn staged_fold_count(
    rows: &[(&[&str], &[i64])],
    indexes: &[&str],
    cypher: &str,
    params: &BTreeMap<String, Value>,
) -> (u32, i64) {
    let g = Graph::default();
    g.begin_write().unwrap();
    for (labels, ids) in rows {
        seed_id_nodes(&g, labels, ids.iter().copied(), &[]);
    }
    g.commit_write();
    for ddl in indexes {
        exec_autocommit(&g, ddl).unwrap();
    }
    let _ = take_kernel_engagements();
    let fast = count_scalar(&g, cypher, params);
    let fallback = with_kernels_disabled(|| count_scalar(&g, cypher, params));
    assert_eq!(fast, fallback, "the fold's answer matches the walker's");
    (take_kernel_engagements(), fast)
}

/// A negated pattern label (`:Person&!Post`) never takes the count
/// fold: its positive base (`Person`) keys a superset scan the fold
/// would count wholesale, so the shape declines to the path that
/// filters per candidate — the count stays the filtered one, fold or
/// no fold.
#[test]
fn a_negated_pattern_label_declines_the_count_fold() {
    let (engagements, fast) = staged_fold_count(
        &[
            (&["Person"], &[10, 20, 30]),
            (&["Person", "Post"], &[40, 50]),
            (&["Post"], &[60]),
        ],
        &["CREATE RANGE INDEX person_id FOR (n:Person) ON (n.id)"],
        "MATCH (n:Person&!Post) WHERE n.id < $maxId RETURN count(*) AS n",
        &BTreeMap::from([("maxId".into(), Value::Int(100))]),
    );
    assert_eq!(
        engagements, 0,
        "a mixed base's superset scan must not be counted wholesale"
    );
    assert_eq!(fast, 3);
}

/// The fold's arms stay per-arm (`[[C, A], [C, B]]`) — the base's
/// population never re-routes the fold to a base-keyed count: a
/// base-only decoy (`:Extra`, neither disjunct) stays out of the
/// count.
#[test]
fn the_fold_counts_per_arm_not_its_base() {
    let (engagements, fast) = staged_fold_count(
        &[
            (&["Person", "Extra"], &[6]),
            (&["Post", "Extra"], &[7]),
            (&["Extra"], &[8]),
        ],
        &[
            "CREATE RANGE INDEX person_id FOR (n:Person) ON (n.id)",
            "CREATE RANGE INDEX post_id FOR (n:Post) ON (n.id)",
        ],
        "MATCH (n:Extra&(Person|Post)) WHERE n.id < 100 RETURN count(*) AS n",
        &BTreeMap::new(),
    );
    assert_eq!(engagements, 1, "the fold shape still folds");
    assert_eq!(
        fast, 2,
        "the base-only decoy stays out of the per-arm count"
    );
}

#[test]
fn zero_copy_guarded_single_scalar_group_by_equivalence_and_overlay_parity() {
    use crate::exec::test_support::{exec_autocommit, exec_cypher};

    let g = Graph::default();
    // Mix ints, integral floats (1.0 ≡ 1, -0.0 ≡ 0), non-integral floats,
    // NaNs (each distinct), strings, booleans, and nulls.
    exec_autocommit(
        &g,
        "CREATE
            (:Item {k: 1, v: 10}),
            (:Item {k: 1.0, v: 20}),
            (:Item {k: 0, v: 3}),
            (:Item {k: -0.0, v: 4}),
            (:Item {k: 1.5, v: 5}),
            (:Item {k: 1.5, v: 6}),
            (:Item {k: 0.0 / 0.0, v: 1}),
            (:Item {k: 0.0 / 0.0, v: 2}),
            (:Item {k: 'a', v: 7}),
            (:Item {k: 'a', v: 8}),
            (:Item {k: true, v: 9}),
            (:Item {k: false, v: 11}),
            (:Item {v: 12}),
            (:Item {v: 13})",
    )
    .unwrap();

    let res = exec_cypher(
        &g,
        "MATCH (n:Item) RETURN n.k AS k, count(*) AS c, sum(n.v) AS s",
    );
    // Groups expected:
    // - 1 / 1.0 (c=2, s=30)
    // - 0 / -0.0 (c=2, s=7)
    // - 1.5 (c=2, s=11)
    // - NaN #1 (c=1, s=1)
    // - NaN #2 (c=1, s=2)
    // - 'a' (c=2, s=15)
    // - true (c=1, s=9)
    // - false (c=1, s=11)
    // - null (c=2, s=25)
    assert_eq!(res.rows.len(), 9, "rows: {:?}", res.rows);
    let total_count: i64 = res
        .rows
        .iter()
        .map(|r| r[1].as_int().expect("count int"))
        .sum();
    let total_sum: i64 = res
        .rows
        .iter()
        .map(|r| r[2].as_int().expect("sum int"))
        .sum();
    assert_eq!(total_count, 14);
    assert_eq!(
        total_sum,
        10 + 20 + 3 + 4 + 5 + 6 + 1 + 2 + 7 + 8 + 9 + 11 + 12 + 13
    );

    // Verify uncommitted write overlay falls back cleanly and sees the new node.
    let scratch = write_scratch(&g);
    exec_write(&g, &scratch, "CREATE (:Item {k: 'a', v: 100})").unwrap();
    let eg = ExecGraph::write(&g, &scratch);
    let overlay_res = exec_cypher_on(
        &eg,
        "MATCH (n:Item) WHERE n.k = 'a' RETURN n.k AS k, count(*) AS c, sum(n.v) AS s",
    );
    assert_eq!(
        overlay_res.rows,
        vec![vec![
            Value::String("a".into()),
            Value::Int(3),
            Value::Int(115)
        ]]
    );
}
