//! Executor-level end-to-end tests for plain `LIMIT` / `SKIP` cap forwarding
//! into mixed-crossover disjunction `seek_union` (plus `ORDER BY`, `DISTINCT`,
//! and uncapped controls).

use std::collections::HashSet;

use relate_core::Value;

use crate::exec::test_support::exec_cypher;
use crate::graph::test_support::mixed_crossover_store;

#[test]
fn plain_limit_and_skip_limit_end_to_end_on_mixed_crossover_disjunction() {
    let fixture = mixed_crossover_store();
    let g = &fixture.graph;

    // 1. Plain LIMIT 5 with residual filter: cap forwards into seek_union,
    //    declining seek_union (1800 <= 4*500) and halting at 5 admitted rows.
    let _ = crate::ctx::take_node_reads();
    let r_lim = exec_cypher(
        g,
        "MATCH (n:Person|Post) WHERE n.id < 300 AND n.id >= 10 RETURN n.id AS id LIMIT 5",
    );
    let reads_lim = crate::ctx::take_node_reads();
    assert_eq!(r_lim.rows.len(), 5);
    assert!(r_lim
        .rows
        .iter()
        .all(|r| matches!(r[0], Value::Int(v) if (10..300).contains(&v))));
    assert_eq!(
        reads_lim, 1800,
        "plain LIMIT should forward plain_want and decline mixed-crossover seek_union"
    );

    // 2. SKIP 3 LIMIT 5: forwards want = 8, emits 5 valid rows.
    let _ = crate::ctx::take_node_reads();
    let r_skip = exec_cypher(
        g,
        "MATCH (n:Person|Post) WHERE n.id < 300 RETURN n.id AS id SKIP 3 LIMIT 5",
    );
    let reads_skip = crate::ctx::take_node_reads();
    assert_eq!(r_skip.rows.len(), 5);
    assert!(r_skip
        .rows
        .iter()
        .all(|r| matches!(r[0], Value::Int(v) if (0..300).contains(&v))));
    assert_eq!(
        reads_skip, 1800,
        "SKIP+LIMIT should forward want=8 and decline mixed-crossover seek_union"
    );

    // 3. ORDER BY control: plain_want is None, so seek_union stays engaged (800 candidates)
    //    and returns the exact lowest 5 ids across both arms.
    let _ = crate::ctx::take_node_reads();
    let r_ord = exec_cypher(
        g,
        "MATCH (n:Person|Post) WHERE n.id < 300 RETURN n.id AS id ORDER BY id LIMIT 5",
    );
    let reads_ord = crate::ctx::take_node_reads();
    assert_eq!(
        r_ord.rows,
        vec![
            vec![Value::Int(0)],
            vec![Value::Int(0)],
            vec![Value::Int(1)],
            vec![Value::Int(1)],
            vec![Value::Int(2)],
        ]
    );
    assert_eq!(
        reads_ord, 800,
        "ORDER BY LIMIT must keep seek_union engaged"
    );

    // 4. DISTINCT control: plain_want is None, so seek_union stays engaged (800 candidates)
    //    and returns 5 distinct valid ids.
    let _ = crate::ctx::take_node_reads();
    let r_dist = exec_cypher(
        g,
        "MATCH (n:Person|Post) WHERE n.id < 300 RETURN DISTINCT n.id AS id LIMIT 5",
    );
    let reads_dist = crate::ctx::take_node_reads();
    assert_eq!(r_dist.rows.len(), 5);
    let unique: HashSet<i64> = r_dist
        .rows
        .iter()
        .map(|r| match r[0] {
            Value::Int(v) => v,
            ref other => panic!("expected Int, got {other:?}"),
        })
        .collect();
    assert_eq!(unique.len(), 5);
    assert!(unique.iter().all(|&v| (0..300).contains(&v)));
    assert_eq!(
        reads_dist, 800,
        "DISTINCT LIMIT must keep seek_union engaged"
    );

    // 5. Uncapped control: seek_union stays engaged (800 candidates) and returns all 600 matches.
    let _ = crate::ctx::take_node_reads();
    let r_all = exec_cypher(
        g,
        "MATCH (n:Person|Post) WHERE n.id < 300 RETURN n.id AS id",
    );
    let reads_all = crate::ctx::take_node_reads();
    assert_eq!(r_all.rows.len(), 600);
    assert_eq!(
        reads_all, 800,
        "uncapped query must keep seek_union engaged"
    );
}
