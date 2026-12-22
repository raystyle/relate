//! ADR-0776 at the connection surface: a shortest-path pattern whose
//! relationships carry a predicate answers in search time instead of
//! falling back to trail enumeration. The shapes are the reported ones —
//! a braided chain (every tenth pair bypassed by one hop), an inline
//! relationship predicate that skips nothing, and the legacy
//! `allShortestPaths` spelling whose universal fold lowers into the same
//! per-relationship admission — pinned by their answers, including the
//! cut that leaves no route.

use crate::common;

use common::fixtures::connection;
use common::rows::{count, run_with_params, scalar_one};
use relate::Value;

/// A 150-node chain, a one-hop bypass over every tenth pair (`n` to
/// `n + 2` for multiples of 10), and one `k` property naming each edge:
/// 149 chain hops, 14 bypasses between node 1 and node 150, so the
/// shortest 1→150 route is 135 hops and using the bypasses is forced —
/// skipping any one costs a hop.
fn seeded() -> relate::Connection {
    let mut c = connection();
    common::rows::run(&mut c, "UNWIND range(1, 300) AS k CREATE (:Seg {id: k})");
    common::rows::run(
        &mut c,
        "MATCH (a:Seg), (b:Seg) WHERE b.id = a.id + 1 \
         CREATE (a)-[:R {k: a.id + '>' + b.id}]->(b)",
    );
    common::rows::run(
        &mut c,
        "MATCH (a:Seg), (b:Seg) WHERE a.id % 10 = 0 AND b.id = a.id + 2 \
         CREATE (a)-[:R {k: a.id + '>' + b.id}]->(b)",
    );
    c
}

/// The report's statement 2: the same `ALL SHORTEST` with a relationship
/// predicate inside the quantifier that skips nothing answers the same
/// route as the predicate-free spelling — the predicate rides the
/// search's per-relationship admission (ADR-0776), where it used to
/// decline to trail enumeration.
#[test]
fn an_inline_rel_predicate_that_skips_nothing_answers_the_same_route() {
    let mut c = seeded();
    let plain = "MATCH (a:Seg {id: 1}), (b:Seg {id: 150}) \
                 MATCH p = ALL SHORTEST (a)-[:R]->{0,200}(b) RETURN size(relationships(p)) AS hops";
    let pred = "MATCH (a:Seg {id: 1}), (b:Seg {id: 150}) \
                MATCH p = ALL SHORTEST (a)-[r:R WHERE NOT r.k IN $cut]->{0,200}(b) \
                RETURN size(relationships(p)) AS hops";
    assert_eq!(scalar_one(&mut c, plain), Value::Int(135));
    let params = [("cut".to_string(), Value::List(Vec::new().into()))];
    let got = run_with_params(&mut c, pred, params.iter().cloned().collect()).rows;
    assert_eq!(got, vec![vec![Value::Int(135)]]);
    // The predicate's trail is the reported one: the bypass at 10 is
    // taken and the chain hop it skips is not.
    let ks = "MATCH (a:Seg {id: 1}), (b:Seg {id: 150}) \
              MATCH p = ALL SHORTEST (a)-[r:R WHERE NOT r.k IN $cut]->{0,200}(b) \
              RETURN size([x IN r WHERE x.k = '10>12']) AS bypass, \
                     size([x IN r WHERE x.k = '10>11']) AS skipped";
    let got = run_with_params(&mut c, ks, params.iter().cloned().collect()).rows;
    assert_eq!(got, vec![vec![Value::Int(1), Value::Int(0)]]);
}

/// The cut the report's statement 4 makes, on the inline-predicate
/// spelling: `5>6` has no bypass, so no route exists and the count is
/// zero — proven by search exhaustion of the admitted component, not by
/// enumerating trails.
#[test]
fn an_inline_rel_predicate_that_cuts_the_only_bridge_answers_nothing() {
    let mut c = seeded();
    let q = "MATCH (a:Seg {id: 1}), (b:Seg {id: 150}) \
             MATCH p = ALL SHORTEST (a)-[r:R WHERE NOT r.k IN $cut]->{0,200}(b) \
             RETURN count(p) AS paths";
    let params = [(
        "cut".to_string(),
        Value::List(vec![Value::String("5>6".into())].into()),
    )];
    let got = run_with_params(&mut c, q, params.iter().cloned().collect()).rows;
    assert_eq!(got, vec![vec![Value::Int(0)]]);
    // A bypassed bridge instead: `10>12` is bypassed by `10>11>12`, so
    // the route exists and is one hop longer.
    let params = [(
        "cut".to_string(),
        Value::List(vec![Value::String("10>12".into())].into()),
    )];
    let hops = "MATCH (a:Seg {id: 1}), (b:Seg {id: 150}) \
                MATCH p = ALL SHORTEST (a)-[r:R WHERE NOT r.k IN $cut]->{0,200}(b) \
                RETURN size(relationships(p)) AS hops";
    let got = run_with_params(&mut c, hops, params.iter().cloned().collect()).rows;
    assert_eq!(got, vec![vec![Value::Int(136)]]);
}

/// The report's statements 3 and 4: the legacy `allShortestPaths`
/// spelling with a clause-level `none(… IN relationships(p) …)` — a
/// universal per-relationship fold — lowers into the same admission
/// (ADR-0776), so the no-route case answers by search exhaustion.
#[test]
fn the_function_spelling_rel_fold_answers_by_search() {
    let mut c = seeded();
    let q = "MATCH (a:Seg {id: 1}), (b:Seg {id: 150}) \
             MATCH p = allShortestPaths((a)-[:R*0..200]->(b)) \
             WHERE none(r IN relationships(p) WHERE r.k IN $cut) \
             RETURN size(relationships(p)) AS hops";
    for (cut, want) in [(&[] as &[&str], Some(135)), (&["5>6"], None)] {
        let params = [(
            "cut".to_string(),
            Value::List(
                cut.iter()
                    .map(|k| Value::String((*k).into()))
                    .collect::<Vec<_>>()
                    .into(),
            ),
        )];
        let got = run_with_params(&mut c, q, params.iter().cloned().collect()).rows;
        match want {
            Some(want) => assert_eq!(got, vec![vec![Value::Int(want)]], "for cut {cut:?}"),
            None => assert!(got.is_empty(), "a route survived the cut: {got:?}"),
        }
    }
    // The keyword spelling keeps the post-filter (ADR-0600): the same
    // cut on `ALL SHORTEST` selects the 135-hop route first and the
    // fold drops it, so no row — the shorter-than-selected route the
    // function form answered is not promoted.
    let keyword = "MATCH (a:Seg {id: 1}), (b:Seg {id: 150}) \
                   MATCH p = ALL SHORTEST (a)-[:R]->{0,200}(b) \
                   WHERE none(r IN relationships(p) WHERE r.k IN $cut) \
                   RETURN size(relationships(p)) AS hops";
    let params = [(
        "cut".to_string(),
        Value::List(vec![Value::String("10>12".into())].into()),
    )];
    let got = run_with_params(&mut c, keyword, params.iter().cloned().collect()).rows;
    assert!(got.is_empty(), "the post-filter kept a row: {got:?}");
}

/// The property-map spelling rides the same admission: `{k: …}` admits
/// one relationship, so the 1→2 trail is that single hop.
#[test]
fn the_rel_property_map_spelling_answers_by_search() {
    let mut c = seeded();
    assert_eq!(
        count(
            &mut c,
            "MATCH (a:Seg {id: 1}), (b:Seg {id: 2}) \
             MATCH p = ANY SHORTEST (a)-[:R {k: '1>2'}]->{0,200}(b) RETURN count(p)",
        ),
        1
    );
    // The map admits only the 1→2 edge: 1→3 has no admitted route.
    assert_eq!(
        count(
            &mut c,
            "MATCH (a:Seg {id: 1}), (b:Seg {id: 3}) \
             MATCH p = ANY SHORTEST (a)-[:R {k: '1>2'}]->{0,200}(b) RETURN count(p)",
        ),
        0
    );
}

/// Regression test for REL8-3480: undirected `ANY SHORTEST` with an inline
/// quantified relationship predicate (`-[e:E WHERE e.w IS NOT NULL]-{1,100}`)
/// on a 5x5 grid must execute via per-relationship search admission (ADR-0776)
/// with bounded db hits and memory instead of exponential trail enumeration.
#[test]
fn any_shortest_undirected_quantified_rel_predicate_on_grid_stays_bounded() {
    let mut c = connection();
    common::rows::run(
        &mut c,
        "UNWIND range(0, 4) AS r UNWIND range(0, 4) AS col CREATE (:Cell {r: r, c: col})",
    );
    common::rows::run(
        &mut c,
        "MATCH (a:Cell), (b:Cell) \
         WHERE (b.r = a.r AND b.c = a.c + 1) OR (b.r = a.r + 1 AND b.c = a.c) \
         CREATE (a)-[:E {w: 1}]->(b)",
    );

    let res = c
        .query(
            "PROFILE MATCH (s:Cell {r: 0, c: 0}), (t:Cell {r: 4, c: 4}) \
             MATCH p = ANY SHORTEST (s)-[e:E WHERE e.w IS NOT NULL]-{1,100}(t) \
             RETURN size(relationships(p)) AS hops",
        )
        .unwrap();
    assert_eq!(res.rows, vec![vec![Value::Int(8)]]);

    let tree = common::plan::plan(&res);
    let db_hits = common::plan::tree_metric(tree, |m| m.db_hits);
    let mem_bytes = common::plan::tree_metric(tree, |m| m.memory_bytes);
    assert!(
        db_hits < 10_000,
        "5x5 grid ANY SHORTEST with rel predicate must stay search-bounded, got {db_hits} db_hits"
    );
    assert!(
        mem_bytes < 1_000_000,
        "5x5 grid ANY SHORTEST with rel predicate must stay memory-bounded, got {mem_bytes} bytes"
    );
}
