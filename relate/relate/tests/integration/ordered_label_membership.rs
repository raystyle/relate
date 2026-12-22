//! End-to-end correctness and `PROFILE` db-hit tests for tiered ordered label
//! membership (ADR-0898 / REL8-3015):
//! 1. Labeled `ORDER BY id(n) [ASC|DESC] LIMIT k` with size-independent db hits
//! 2. Labeled `ORDER BY id(n) [ASC|DESC] SKIP s LIMIT k` via exactness-window
//!    `popcnt` jump + `SKIP >= count` zero-hit exit
//! 3. Labeled `WHERE id(n) > / >= / < / <= $a` perturbations (mirrored,
//!    inline `WHERE`, literal, compound band, combined with `DESC LIMIT`)
//! 4. Multi-label `(n:A:B)` ordered stop and label-expression `(n:A|B)` decline
//! 5. Exactness-window declines under deletes, `REMOVE n:L`, explicit-tx
//!    writes, and `DISTINCT`.

use std::collections::BTreeMap;

use crate::common;

use common::plan::{plan, tree_metric};
use common::rows::{run, run_with_params};
use relate::{Connection, Database, QueryResult, Value};

/// Build a 3-label equal-size graph with `per_label` nodes of each label
/// (`:Person` at `3*i`, `:Post` at `3*i + 1`, `:Comment` at `3*i + 2`), plus
/// `:Vip` on every 10th `:Person`.
fn build_three_label_db(per_label: i64) -> (Database, Connection) {
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    run_with_params(
        &mut c,
        "UNWIND range(0, $last) AS i
         CREATE (:Person {v: i}), (:Post {v: i}), (:Comment {v: i})",
        BTreeMap::from([("last".to_string(), Value::Int(per_label - 1))]),
    );
    run(&mut c, "MATCH (p:Person) WHERE p.v % 10 = 0 SET p:Vip");
    (db, c)
}

fn col_ints(res: &QueryResult, col: usize) -> Vec<i64> {
    res.rows
        .iter()
        .map(|row| match row.get(col) {
            Some(Value::Int(v)) => *v,
            other => panic!("expected Int at col {col}, got {other:?}"),
        })
        .collect()
}

fn profile_db_hits(res: &QueryResult) -> u64 {
    tree_metric(plan(res), |m| m.db_hits)
}

#[test]
fn labeled_order_by_id_asc_and_desc_are_size_independent() {
    let (_db_s, mut small) = build_three_label_db(300);
    let (_db_l, mut large) = build_three_label_db(3_000);

    for (dir, small_exp, large_exp) in [
        (
            "ASC",
            (0..10).map(|i| i * 3).collect::<Vec<_>>(),
            (0..10).map(|i| i * 3).collect::<Vec<_>>(),
        ),
        (
            "DESC",
            (290..300).rev().map(|i| i * 3).collect::<Vec<_>>(),
            (2_990..3_000).rev().map(|i| i * 3).collect::<Vec<_>>(),
        ),
    ] {
        let q = format!("PROFILE MATCH (n:Person) RETURN id(n) ORDER BY id(n) {dir} LIMIT 10");
        let rs = run(&mut small, &q);
        let rl = run(&mut large, &q);
        assert_eq!(col_ints(&rs, 0), small_exp);
        assert_eq!(col_ints(&rl, 0), large_exp);
        let hs = profile_db_hits(&rs);
        let hl = profile_db_hits(&rl);
        assert_eq!(hs, hl, "labeled {dir} db_hits must be size-independent");
        assert!(hl <= 128, "labeled {dir} db_hits too high: {hl}");
    }
}

#[test]
fn labeled_skip_limit_jumps_via_exactness_window_and_is_size_independent() {
    let (_db_s, mut small) = build_three_label_db(300);
    let (_db_l, mut large) = build_three_label_db(3_000);

    let r_asc_s = run(
        &mut small,
        "PROFILE MATCH (n:Person) RETURN id(n) ORDER BY id(n) ASC SKIP 150 LIMIT 10",
    );
    let r_asc_l = run(
        &mut large,
        "PROFILE MATCH (n:Person) RETURN id(n) ORDER BY id(n) ASC SKIP 2000 LIMIT 10",
    );
    assert_eq!(
        col_ints(&r_asc_s, 0),
        (150..160).map(|i| i * 3).collect::<Vec<_>>()
    );
    assert_eq!(
        col_ints(&r_asc_l, 0),
        (2_000..2_010).map(|i| i * 3).collect::<Vec<_>>()
    );
    assert_eq!(profile_db_hits(&r_asc_s), profile_db_hits(&r_asc_l));
    assert!(profile_db_hits(&r_asc_l) <= 128);

    let r_desc_s = run(
        &mut small,
        "PROFILE MATCH (n:Person) RETURN id(n) ORDER BY id(n) DESC SKIP 150 LIMIT 10",
    );
    let r_desc_l = run(
        &mut large,
        "PROFILE MATCH (n:Person) RETURN id(n) ORDER BY id(n) DESC SKIP 2000 LIMIT 10",
    );
    assert_eq!(
        col_ints(&r_desc_s, 0),
        (140..150).rev().map(|i| i * 3).collect::<Vec<_>>()
    );
    assert_eq!(
        col_ints(&r_desc_l, 0),
        (990..1_000).rev().map(|i| i * 3).collect::<Vec<_>>()
    );
    assert_eq!(profile_db_hits(&r_desc_s), profile_db_hits(&r_desc_l));
    assert!(profile_db_hits(&r_desc_l) <= 128);

    // SKIP >= label count returns 0 rows with 0 db hits.
    let r_past = run(
        &mut large,
        "PROFILE MATCH (n:Person) RETURN id(n) ORDER BY id(n) ASC SKIP 10000 LIMIT 10",
    );
    assert!(r_past.rows.is_empty());
    assert_eq!(profile_db_hits(&r_past), 0);
}

#[test]
fn labeled_id_range_seek_perturbations_are_exact_and_size_independent() {
    let (_db_s, mut small) = build_three_label_db(300);
    let (_db_l, mut large) = build_three_label_db(3_000);

    for (c, per_label) in [(&mut small, 300i64), (&mut large, 3_000i64)] {
        let cutoff = (per_label - 10) * 3;
        let expected: Vec<i64> = (per_label - 10..per_label).map(|i| i * 3).collect();
        let params = BTreeMap::from([("a".to_string(), Value::Int(cutoff))]);

        let r_gte = run_with_params(
            c,
            "PROFILE MATCH (n:Person) WHERE id(n) >= $a RETURN id(n)",
            params.clone(),
        );
        assert_eq!(col_ints(&r_gte, 0), expected);

        let r_gt = run_with_params(
            c,
            "PROFILE MATCH (n:Person) WHERE id(n) > $a RETURN id(n)",
            BTreeMap::from([("a".to_string(), Value::Int(cutoff - 1))]),
        );
        assert_eq!(col_ints(&r_gt, 0), expected);

        let r_mirrored = run_with_params(
            c,
            "PROFILE MATCH (n:Person) WHERE $a <= id(n) RETURN id(n)",
            params.clone(),
        );
        assert_eq!(col_ints(&r_mirrored, 0), expected);

        let r_inline = run_with_params(
            c,
            "PROFILE MATCH (n:Person WHERE id(n) >= $a) RETURN id(n)",
            params.clone(),
        );
        assert_eq!(col_ints(&r_inline, 0), expected);

        let r_literal = run(
            c,
            &format!("PROFILE MATCH (n:Person) WHERE id(n) >= {cutoff} RETURN id(n)"),
        );
        assert_eq!(col_ints(&r_literal, 0), expected);

        for (name, r) in [
            ("gte", &r_gte),
            ("gt", &r_gt),
            ("mirrored", &r_mirrored),
            ("inline", &r_inline),
            ("literal", &r_literal),
        ] {
            let hits = profile_db_hits(r);
            assert!(
                hits <= 80,
                "{name} at per_label={per_label} scanned too many db_hits: {hits}"
            );
        }
    }

    // Combined range bound + DESC + LIMIT (clause and inline WHERE).
    let params = BTreeMap::from([("a".to_string(), Value::Int(7_500))]);
    let r_clause = run_with_params(
        &mut large,
        "PROFILE MATCH (n:Person) WHERE id(n) < $a RETURN id(n) ORDER BY id(n) DESC LIMIT 10",
        params.clone(),
    );
    let r_inline = run_with_params(
        &mut large,
        "PROFILE MATCH (n:Person WHERE id(n) < $a) RETURN id(n) ORDER BY id(n) DESC LIMIT 10",
        params,
    );
    let expected: Vec<i64> = (2_490..2_500).rev().map(|i| i * 3).collect();
    assert_eq!(col_ints(&r_clause, 0), expected);
    assert_eq!(col_ints(&r_inline, 0), expected);
    assert!(profile_db_hits(&r_clause) <= 128);
    assert!(profile_db_hits(&r_inline) <= 128);
}

#[test]
fn multi_label_conjunction_and_label_expression_decline_are_pinned() {
    let (_db_s, mut small) = build_three_label_db(300);
    let (_db_l, mut large) = build_three_label_db(3_000);

    // Multi-label conjunction `(n:Person:Vip)` drives the smallest label (:Vip)
    // in id order and stops after the window.
    let r_multi_s = run(
        &mut small,
        "PROFILE MATCH (n:Person:Vip) RETURN id(n) ORDER BY id(n) DESC LIMIT 5",
    );
    let r_multi_l = run(
        &mut large,
        "PROFILE MATCH (n:Person:Vip) RETURN id(n) ORDER BY id(n) DESC LIMIT 5",
    );
    assert_eq!(col_ints(&r_multi_s, 0), vec![870, 840, 810, 780, 750]);
    assert_eq!(
        col_ints(&r_multi_l, 0),
        vec![8_970, 8_940, 8_910, 8_880, 8_850]
    );
    assert!(profile_db_hits(&r_multi_l) <= 128);

    // Label expression `(n:Person|Post)` declines NodeIdWalk cleanly and returns
    // exact results for both ASC and DESC.
    let r_or_asc = run(
        &mut small,
        "MATCH (n:Person|Post) RETURN id(n) ORDER BY id(n) ASC LIMIT 6",
    );
    assert_eq!(col_ints(&r_or_asc, 0), vec![0, 1, 3, 4, 6, 7]);
    let r_or_desc = run(
        &mut small,
        "MATCH (n:Person|Post) RETURN id(n) ORDER BY id(n) DESC LIMIT 4",
    );
    assert_eq!(col_ints(&r_or_desc, 0), vec![898, 897, 895, 894]);
}

#[test]
fn labeled_exactness_window_declines_cleanly_on_deletes_relabels_tx_writes_and_distinct() {
    let (_db, mut c) = build_three_label_db(300);

    // Delete node 6 (:Person) and relabel node 12 (REMOVE :Person).
    run(&mut c, "MATCH (n:Person) WHERE id(n) = 6 DELETE n");
    run(&mut c, "MATCH (n:Person) WHERE id(n) = 12 REMOVE n:Person");

    let r_asc = run(
        &mut c,
        "MATCH (n:Person) RETURN id(n) ORDER BY id(n) ASC SKIP 5 LIMIT 4",
    );
    // Remaining :Person ids start: 0, 3, 9, 15, 18, 21, 24, 27, 30...
    assert_eq!(col_ints(&r_asc, 0), vec![21, 24, 27, 30]);

    let r_desc = run(
        &mut c,
        "MATCH (n:Person) RETURN id(n) ORDER BY id(n) DESC SKIP 2 LIMIT 3",
    );
    assert_eq!(col_ints(&r_desc, 0), vec![891, 888, 885]);

    // Explicit transaction uncommitted writes + bounded range scan.
    c.begin().unwrap();
    run(&mut c, "MATCH (n:Person) WHERE id(n) = 3 DELETE n");
    run(&mut c, "MATCH (n:Person) WHERE id(n) = 30 SET n.v = 9999");
    run(&mut c, "CREATE (:Person {v: 12345})");
    let r_tx = run(
        &mut c,
        "MATCH (n:Person) RETURN id(n) ORDER BY id(n) ASC SKIP 1 LIMIT 3",
    );
    // Remaining start: 0, 9, 15, 18...
    assert_eq!(col_ints(&r_tx, 0), vec![9, 15, 18]);

    let r_tx_range = run(
        &mut c,
        "MATCH (n:Person) WHERE id(n) >= 27 AND id(n) <= 33 RETURN id(n), n.v ORDER BY id(n)",
    );
    assert_eq!(col_ints(&r_tx_range, 0), vec![27, 30, 33]);
    assert_eq!(col_ints(&r_tx_range, 1), vec![9, 9999, 11]);
    c.rollback().unwrap();

    // DISTINCT must still return exact rows.
    let r_distinct = run(
        &mut c,
        "MATCH (n:Person) RETURN DISTINCT id(n) ORDER BY id(n) ASC SKIP 5 LIMIT 3",
    );
    assert_eq!(col_ints(&r_distinct, 0), vec![21, 24, 27]);
}
