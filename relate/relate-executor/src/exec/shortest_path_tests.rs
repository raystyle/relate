//! Expression-form and bidirectional shortest-path searches: the miss cap,
//! the shallow hit, LABS-196's stop after a meet, and ADR-0189's pinned
//! counterexamples.

use relate_core::Value;

use crate::graph::Graph;
use crate::shortest::test_support::{
    assert_common_end_nodes, counting_expands, counting_streamed_trails, TernaryTree,
};

use super::test_support::{exec_cypher, try_exec_cypher, Builder};

/// The three-node chain `a-[:KNOWS]->b-[:KNOWS]->c` the acceptance fixture
/// uses.
fn knows_chain() -> Graph {
    let g = Builder::new();
    let (a, b) = (g.node("a", &[]), g.node("b", &[]));
    let c = g.node("c", &[]);
    g.edge(a, b);
    g.edge(b, c);
    g.done()
}

/// 51N23 (live Neo4j 2026.10.1): a `shortestPath()`/`allShortestPaths()`
/// pattern that names the same node variable at both ends is rejected even
/// when the graph is empty; a pair of distinct endpoints that resolve to
/// one node is rejected at run time unless the lower bound is 0, and the
/// keyword selectors keep their closed walks.
#[test]
fn shortest_path_function_rejects_common_end_nodes() {
    // Static: the same variable at both ends rejects before any row (live
    // raises on an empty graph), whatever the lower bound.
    let empty = Graph::default();
    for query in [
        "MATCH p = shortestPath((a)-[*]-(a)) RETURN p",
        "MATCH p = shortestPath((a)-[*0..]-(a)) RETURN p",
        "MATCH p = allShortestPaths((a)-[*]-(a)) RETURN p",
        "MATCH p = allShortestPaths((a)-[*0..]-(a)) RETURN p",
    ] {
        let err = try_exec_cypher(&empty, query)
            .err()
            .expect("expected 51N23");
        assert_common_end_nodes(&err, query);
    }

    // Runtime: distinct endpoint variables that bind one node reject the
    // pair; a lower bound of 0 answers the zero-length path instead.
    let g = knows_chain();
    let query = "MATCH (a), (b) MATCH p = shortestPath((a)-[*]-(b)) RETURN p";
    let err = try_exec_cypher(&g, query).err().expect("expected 51N23");
    assert_common_end_nodes(&err, query);
    assert_eq!(
        exec_cypher(
            &g,
            "MATCH (a), (b) MATCH p = shortestPath((a)-[*0..]-(b)) RETURN p"
        )
        .rows
        .len(),
        9,
        "the min-length-zero pairs answer their zero-length paths"
    );

    // The keyword spellings keep the closed walks the function forms reject.
    assert!(try_exec_cypher(&g, "MATCH p = ANY SHORTEST (a)-[*]-(a) RETURN p").is_ok());
    assert!(try_exec_cypher(&g, "MATCH p = ALL SHORTEST (a)-[*]-(a) RETURN p").is_ok());

    // The rejection is per input row, as live evaluates it: a statement
    // whose preceding clause answers no row answers zero rows, not 51N23.
    assert_eq!(
        exec_cypher(
            &g,
            "MATCH (x) WHERE false MATCH p = shortestPath((a)-[*]-(a)) RETURN p"
        )
        .rows
        .len(),
        0
    );
}

/// The expression form's runtime half of 51N23: a bound start and end that
/// resolve to the same node reject the pair, and a lower bound of 0 answers
/// the zero-length path.
#[test]
fn shortest_path_expression_rejects_common_end_nodes() {
    let g = knows_chain();
    let query = "MATCH (a) RETURN shortestPath((a)-[*]-(a)) AS p";
    let err = try_exec_cypher(&g, query).err().expect("expected 51N23");
    assert_common_end_nodes(&err, query);
    let query = "MATCH (a), (b) RETURN shortestPath((a)-[*]-(b)) AS p";
    let err = try_exec_cypher(&g, query).err().expect("expected 51N23");
    assert_common_end_nodes(&err, query);
    assert_eq!(
        exec_cypher(&g, "MATCH (a) RETURN shortestPath((a)-[*0..]-(a)) AS p")
            .rows
            .len(),
        3
    );
    assert_eq!(
        exec_cypher(
            &g,
            "MATCH (a), (b) RETURN shortestPath((a)-[*0..]-(b)) AS p"
        )
        .rows
        .len(),
        9
    );
}

#[test]
fn shortest_path_miss_does_not_walk_two_max_hop_balls() {
    let g = Builder::new();
    let a = g.node("a", &["N"]);
    let b = g.node("b", &["N"]);
    for _ in 0..12 {
        let mid = g.anon(&["L"]);
        g.edge(a, mid);
        for _ in 0..12 {
            g.edge(mid, g.anon(&["L"]));
        }
    }
    for _ in 0..12 {
        let mid = g.anon(&["R"]);
        g.edge(mid, b);
        for _ in 0..12 {
            g.edge(g.anon(&["R"]), mid);
        }
    }
    let g = g.done();
    let q = "MATCH (a:N {id: 'a'}), (b:N {id: 'b'}) \
             RETURN shortestPath((a)-[:E*1..3]->(b)) AS p";
    let (rows, walks) = counting_expands(|| exec_cypher(&g, q).rows);
    assert_eq!(rows[0][0], Value::Null);
    // Uncapped bidir walks both 12+144 balls (~312). The miss cap
    // expands one 2-hop side plus the other origin ring (~168).
    assert!(walks < 250, "miss walked two 3-hop balls: walks={walks}");
    assert!(
        walks > 100,
        "expected to expand at least one 2-hop ring: walks={walks}"
    );
}

#[test]
fn shallow_three_hop_hit_does_not_walk_full_second_layer() {
    let g = Builder::new();
    let start = g.node("s", &["N"]);
    let end = g.node("e", &["N"]);
    let m2 = g.anon(&["M"]);
    g.edge(m2, end);
    for _ in 0..40 {
        let mid = g.anon(&["M"]);
        g.edge(start, mid);
        for _ in 0..15 {
            g.edge(mid, g.anon(&["D"]));
        }
    }
    let m1 = g.anon(&["M"]);
    g.chain(&[start, m1, m2]);
    let g = g.done();
    let q = "MATCH (a:N {id: 's'}), (b:N {id: 'e'}) \
             RETURN length(shortestPath((a)-[:E*1..3]->(b))) AS hops";
    let (rows, walks) = counting_expands(|| exec_cypher(&g, q).rows);
    assert_eq!(rows[0][0], Value::Int(3));
    // 1-hop sets are ~41 + 1. First-meet walks the newest start-neigh
    // (m1) only, not 40×15 decoy edges.
    assert!(walks < 120, "finished a 2-hop layer: walks={walks}");
}

/// LABS-196 shape: `s` has 500 outgoing edges into a 1,000-node cycle with
/// chords, plus the 3-hop path s→a→b→t. `t` heads a fan-in tree six
/// levels deep, so the backward ball keeps growing while it stays smaller
/// than the forward depth-1 queue.
fn labs196_graph() -> Graph {
    let g = Builder::new();
    let (s, t) = (g.node("s", &["N"]), g.node("t", &["N"]));
    let ring: Vec<_> = (0..1000).map(|_| g.anon(&["M"])).collect();
    for (i, &n) in ring.iter().enumerate() {
        g.edge(n, ring[(i + 1) % ring.len()]);
        g.edge(n, ring[(i * 31 + 7) % ring.len()]);
    }
    for &n in &ring[..500] {
        g.edge(s, n);
    }
    let (a, b) = (g.anon(&["M"]), g.anon(&["M"]));
    g.chain(&[s, a, b, t]);
    g.fan_in_tree(t, 6);
    g.done()
}

/// For a bound-endpoint `shortestPath` query with `{pattern}` in it, the
/// length it returns and the shortest-path expansions it took at `*1..4`
/// and `*1..8`.
fn labs196_depths(g: &Graph, query: &str, pattern: &str) -> [(Value, u64); 2] {
    [4, 8].map(|max| {
        let q = query.replace("{pattern}", &pattern.replace("{max}", &max.to_string()));
        let (rows, expands) = counting_expands(|| exec_cypher(g, &q).rows);
        (rows[0][0].clone(), expands)
    })
}

/// LABS-196: once a 3-hop meet is found, raising `max_hops` from 4 to 8
/// must not keep the bidirectional search walking (at most 10% more work).
fn assert_labs196_stops_after_meet(query: &str, pattern: &str) {
    let g = labs196_graph();
    let [(len4, walks4), (len8, walks8)] = labs196_depths(&g, query, pattern);
    assert_eq!(len4, Value::Int(3), "{pattern} *1..4 length");
    assert_eq!(len8, Value::Int(3), "{pattern} *1..8 length");
    assert!(walks4 > 0, "{query} with {pattern} did not run the BFS");
    assert!(
        walks8 * 10 <= walks4 * 11,
        "{query} with {pattern}: *1..8 walked {walks8}, *1..4 walked {walks4}"
    );
}

const LABS196_EXPRESSION: &str = "MATCH (s:N {id: 's'}), (t:N {id: 't'}) \
     RETURN length(shortestPath({pattern})) AS hops";
const LABS196_MATCH: &str = "MATCH (s:N {id: 's'}), (t:N {id: 't'}) \
     MATCH p = shortestPath({pattern}) RETURN length(p) AS hops";

#[test]
fn labs196_expression_shortest_path_stops_after_meet() {
    assert_labs196_stops_after_meet(LABS196_EXPRESSION, "(s)-[*1..{max}]->(t)");
}

#[test]
fn labs196_match_shortest_path_stops_after_meet() {
    assert_labs196_stops_after_meet(LABS196_MATCH, "(s)-[*1..{max}]->(t)");
}

#[test]
fn labs196_undirected_shortest_path_stops_after_meet() {
    for query in [LABS196_EXPRESSION, LABS196_MATCH] {
        assert_labs196_stops_after_meet(query, "(s)-[*1..{max}]-(t)");
    }
}

/// A predicate on a `shortestPath()` variable written on a *later* MATCH
/// clause moves down to the pattern it reads (Neo4j's placement), so the
/// search answers the shortest path that satisfies it instead of filtering
/// the one path it already chose. Pins ShortestPathAcceptance's
/// relationship-expander scenario.
#[test]
fn shortest_path_where_on_a_later_match_selects_the_satisfying_path() {
    let b = Builder::new();
    let x = b.node("x", &["X"]);
    let y = b.node("y", &["Y"]);
    let n3 = b.anon(&[]);
    let n4 = b.anon(&[]);
    b.rel(x, y, "REL", &[("blocked", Value::Bool(true))]);
    b.rel(x, n3, "REL", &[]);
    b.rel(n3, y, "REL", &[("blocked", Value::Bool(true))]);
    b.rel(n3, n4, "REL", &[]);
    b.rel(n4, y, "REL", &[]);
    let g = b.done();
    let rows = exec_cypher(
        &g,
        "MATCH (a:X), (b:Y) \
         MATCH p1 = shortestPath((a)-[r1:REL*]->(b)) \
         MATCH p2 = shortestPath((a)-[r2:REL*]->(b)) \
         WHERE ALL(r IN relationships(p1) WHERE r.blocked IS NULL) \
         RETURN length(p1) AS l1, length(p2) AS l2",
    )
    .rows;
    assert_eq!(rows, vec![vec![Value::Int(3), Value::Int(1)]]);
}

/// The two shortest paths keep their own predicates: one on the path's
/// relationships, one on its nodes, written on the later MATCH. Pins
/// ShortestPathAcceptance's node-and-relationship-expander scenario.
#[test]
fn two_shortest_paths_resolve_their_own_predicates() {
    let b = Builder::new();
    let named = |id: &str, labels: &[&str]| {
        b.prop_node(
            id,
            labels,
            &[("name", Value::String(id.to_string().into()))],
        )
    };
    let x = named("x", &["X"]);
    let y = named("y", &["Y"]);
    let a = named("a", &[]);
    let c = named("c", &[]);
    let unnamed = b.anon(&[]);
    // p1's only unblocked route runs through the unnamed node; p2's only
    // all-named route crosses the blocked relationship.
    b.rel(x, unnamed, "REL", &[]);
    b.rel(unnamed, y, "REL", &[]);
    b.rel(x, a, "REL", &[("blocked", Value::Bool(true))]);
    b.rel(a, c, "REL", &[]);
    b.rel(c, y, "REL", &[]);
    let g = b.done();
    let rows = exec_cypher(
        &g,
        "MATCH (s:X), (t:Y) \
         MATCH p1 = shortestPath((s)-[r1:REL*]->(t)) \
         MATCH p2 = shortestPath((s)-[r2:REL*]->(t)) \
         WHERE ALL(n IN nodes(p2) WHERE n.name IS NOT NULL) \
           AND NONE(r IN relationships(p1) WHERE r.blocked IS NOT NULL) \
         RETURN length(p1) AS l1, length(p2) AS l2",
    )
    .rows;
    assert_eq!(rows, vec![vec![Value::Int(2), Value::Int(3)]]);
}

#[test]
fn all_shortest_with_limit_streams_over_million_path_diamond_chain() {
    // 20 chained diamonds => 2^20 = 1,048,576 shortest trails of length 40.
    // End-to-end Cypher `ALL SHORTEST ... RETURN p LIMIT 5` must halt via
    // `stream_join_at` without materializing the remaining 1M+ trails.
    const STAGES: usize = 20;
    let b = Builder::new();
    let mut spine = Vec::with_capacity(STAGES + 1);
    for i in 0..=STAGES {
        spine.push(b.prop_node(&format!("s{i}"), &["N"], &[("idx", Value::Int(i as i64))]));
    }
    for i in 0..STAGES {
        let top = b.anon(&["N"]);
        let bot = b.anon(&["N"]);
        b.rel(spine[i], top, "R", &[]);
        b.rel(spine[i], bot, "R", &[]);
        b.rel(top, spine[i + 1], "R", &[]);
        b.rel(bot, spine[i + 1], "R", &[]);
    }
    let g = b.done();
    let (rows, emitted) = counting_streamed_trails(|| {
        exec_cypher(
            &g,
            "MATCH p = ALL SHORTEST (a:N {idx: 0})-[:R*..64]->(b:N {idx: 20}) \
             RETURN p LIMIT 5",
        )
        .rows
    });
    assert_eq!(rows.len(), 5);
    assert_eq!(
        emitted, 5,
        "stream_join_at must halt at LIMIT 5 instead of enumerating 2^20 trails"
    );
    for row in &rows {
        let Value::Path(path) = &row[0] else {
            panic!("expected path value, got {:?}", row[0]);
        };
        assert_eq!(path.rels.len(), STAGES * 2);
    }
}
