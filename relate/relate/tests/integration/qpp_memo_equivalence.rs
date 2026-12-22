//! REL8-2242 step 3: a per-start memo of a quantified expansion must be
//! invisible. Every case here pins the answer of a shape the memo has to
//! either replay exactly or bypass (the soundness gates on the ticket),
//! against an oracle that does not use the walker's quantified path: the
//! same pattern spelled as explicit fixed-length chains with explicit
//! relationship-inequality predicates, or hand-computed rows.
//!
//! The suite is the memo's differential harness: it passes on the
//! unmemoized walker (the oracle direction) and must keep passing with
//! the memo on. Each hazard has its own test so a failing memo names it.

use crate::common;

use common::fixtures::connection;
use common::rows::sorted_rows as rows;
use relate::Connection;

/// Rows of several queries, concatenated and sorted (a union of fixed
/// length chains).
fn union(conn: &mut Connection, qs: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = qs.iter().flat_map(|q| rows(conn, q)).collect();
    out.sort();
    out
}

/// Many persons sharing few start cities (the memo-hit shape), a direct
/// City->Country edge, a doubled City->State edge (multiplicity), and a
/// second route out of one city.
fn geography(persons_per_city: usize) -> Connection {
    let mut conn = connection();
    conn.query(
        "CREATE (us:Country {country:'US'}), (de:Country {country:'DE'}),
                (wa:State {n:'WA'})-[:STATE_IN]->(us),
                (by:State {n:'BY'})-[:STATE_IN]->(de),
                (sea:City {city:'Seattle'})-[:CITY_IN]->(wa),
                (sea)-[:CITY_IN]->(wa),
                (muc:City {city:'Munich'})-[:CITY_IN]->(by),
                (dir:City {city:'Direct'})-[:CITY_IN]->(us),
                (muc)-[:CITY_IN]->(de)",
    )
    .unwrap();
    for i in 0..persons_per_city {
        for city in ["Seattle", "Munich", "Direct"] {
            conn.query(&format!(
                "MATCH (c:City {{city:'{city}'}}) CREATE (:Person {{age: {i}}})-[:LIVES_IN]->(c)"
            ))
            .unwrap();
        }
    }
    conn
}

#[test]
fn many_bindings_sharing_a_start_answer_like_the_typed_chains() {
    // 12 persons per city: every start city is entered 12 times, so a
    // memo would hit 11 of them; the rows must still be the typed ones
    let mut conn = geography(12);
    let star = rows(
        &mut conn,
        "MATCH (p:Person)-[:LIVES_IN]->(c:City)-[*1..2]->(co:Country) \
         RETURN p.age AS age, c.city AS city, co.country AS country",
    );
    let typed = union(
        &mut conn,
        &[
            "MATCH (p:Person)-[:LIVES_IN]->(c:City)-[:CITY_IN]->(:State)-[:STATE_IN]->(co:Country) \
             RETURN p.age AS age, c.city AS city, co.country AS country",
            "MATCH (p:Person)-[:LIVES_IN]->(c:City)-[:CITY_IN]->(co:Country) \
             RETURN p.age AS age, c.city AS city, co.country AS country",
        ],
    );
    assert_eq!(star, typed);
    assert!(star.len() > 36, "the doubled edge multiplies rows");
}

#[test]
fn parallel_relationships_keep_their_multiplicity() {
    // Seattle has two CITY_IN edges to the same State: two paths per
    // person, and a memo that stored a distinct-target set would lose one
    let mut conn = geography(3);
    let star = rows(
        &mut conn,
        "MATCH (c:City {city:'Seattle'})-[*2]->(co:Country) RETURN count(*) AS n",
    );
    let typed = rows(
        &mut conn,
        "MATCH (c:City {city:'Seattle'})-[:CITY_IN]->(:State)-[:STATE_IN]->(co:Country) \
         RETURN count(*) AS n",
    );
    assert_eq!(star, typed);
    assert_eq!(star, vec!["[Int(2)]".to_string()]);
}

#[test]
fn a_quantified_predicate_reading_an_outer_variable_is_never_shared() {
    // the QPP's inner WHERE reads the outer `p`: the accepted set for the
    // same start city differs per person, so the memo must bypass. Only
    // CITY_IN iterates, and it never chains (State has no CITY_IN), so the
    // answer is the 1-hop typed chain for persons with age < 3 only
    let mut conn = geography(6);
    let qpp = rows(
        &mut conn,
        "MATCH (p:Person)-[:LIVES_IN]->(c:City) \
         MATCH (c) ((a)-[:CITY_IN]->(b) WHERE p.age < 3){1,2} (x) \
         RETURN p.age AS age, c.city AS city, count(*) AS n",
    );
    let oracle = rows(
        &mut conn,
        "MATCH (p:Person)-[:LIVES_IN]->(c:City)-[:CITY_IN]->(b) WHERE p.age < 3 \
         RETURN p.age AS age, c.city AS city, count(*) AS n",
    );
    assert_eq!(qpp, oracle);
    assert!(!qpp.is_empty());
}

#[test]
fn an_undirected_expansion_honours_the_binding_relationship_per_row() {
    // one MATCH, comma-joined: `r` (the LIVES_IN edge that bound c) is
    // already used when the star starts, so uniqueness removes it from the
    // expansion, and it is a different edge for every person at one city
    let mut conn = geography(5);
    let star = rows(
        &mut conn,
        "MATCH (p:Person)-[r:LIVES_IN]->(c:City), (c)-[*1..2]-(x) \
         RETURN p.age AS age, c.city AS city, count(*) AS n",
    );
    let oracle = union(
        &mut conn,
        &[
            "MATCH (p:Person)-[r:LIVES_IN]->(c:City), (c)-[a]-(x) WHERE a <> r \
             RETURN p.age AS age, c.city AS city, count(*) AS n",
        ],
    );
    let two = rows(
        &mut conn,
        "MATCH (p:Person)-[r:LIVES_IN]->(c:City), (c)-[a]-(m)-[b]-(x) \
         WHERE a <> r AND b <> r AND a <> b \
         RETURN p.age AS age, c.city AS city, count(*) AS n",
    );
    // the star's per-(person, city) totals are the 1-hop plus 2-hop counts
    let mut total = std::collections::BTreeMap::<String, i64>::new();
    for row in oracle.iter().chain(two.iter()) {
        let key = row.rsplit_once(',').map(|(k, _)| k.to_string()).unwrap();
        let n: i64 = row
            .rsplit_once(',')
            .unwrap()
            .1
            .trim_matches(|c: char| !c.is_ascii_digit())
            .parse()
            .unwrap();
        *total.entry(key).or_default() += n;
    }
    let mut got = std::collections::BTreeMap::<String, i64>::new();
    for row in &star {
        let key = row.rsplit_once(',').map(|(k, _)| k.to_string()).unwrap();
        let n: i64 = row
            .rsplit_once(',')
            .unwrap()
            .1
            .trim_matches(|c: char| !c.is_ascii_digit())
            .parse()
            .unwrap();
        got.insert(key, n);
    }
    assert_eq!(got, total);
}

#[test]
fn self_loops_and_cycles_obey_relationship_uniqueness() {
    let mut conn = connection();
    conn.query(
        "CREATE (a:N {k:'a'})-[:E]->(a), (a)-[:E]->(b:N {k:'b'}), (b)-[:E]->(a),
                (b)-[:E]->(c:N {k:'c'})",
    )
    .unwrap();
    // two bindings of the same start, so a memo hits on the second
    let star = rows(
        &mut conn,
        "UNWIND [1,2] AS i MATCH (s:N {k:'a'})-[*1..2]->(t) RETURN i, t.k AS t",
    );
    let one = "MATCH (s:N {k:'a'})-[e1]->(t) RETURN i, t.k AS t";
    let two = "MATCH (s:N {k:'a'})-[e1]->(m)-[e2]->(t) WHERE e1 <> e2 RETURN i, t.k AS t";
    let mut oracle = Vec::new();
    for i in [1, 2] {
        oracle.extend(rows(&mut conn, &format!("WITH {i} AS i {one}")));
        oracle.extend(rows(&mut conn, &format!("WITH {i} AS i {two}")));
    }
    oracle.sort();
    assert_eq!(star, oracle);
}

#[test]
fn different_relationships_and_repeatable_elements_differ_and_stay_distinct() {
    // a 2-cycle a<->b: with relationship uniqueness the 2-hop walk cannot
    // reuse an edge; the memo key must not blur the two semantics
    let mut conn = connection();
    conn.query("CREATE (a:N {k:'a'})-[:E]->(b:N {k:'b'}), (b)-[:E]->(a)")
        .unwrap();
    let unique = rows(
        &mut conn,
        "MATCH (s:N {k:'a'})-[*1..2]->(t) RETURN t.k AS t",
    );
    assert_eq!(
        unique,
        union(
            &mut conn,
            &[
                "MATCH (s:N {k:'a'})-[]->(t) RETURN t.k AS t",
                "MATCH (s:N {k:'a'})-[e1]->()-[e2]->(t) WHERE e1 <> e2 RETURN t.k AS t",
            ]
        )
    );
    let repeatable = rows(
        &mut conn,
        "MATCH REPEATABLE ELEMENTS (s:N {k:'a'})-[*1..2]->(t) RETURN t.k AS t",
    );
    // repeating an edge is allowed: the same two-edge walks, no e1<>e2 test
    assert_eq!(
        repeatable,
        union(
            &mut conn,
            &[
                "MATCH (s:N {k:'a'})-[]->(t) RETURN t.k AS t",
                "MATCH (s:N {k:'a'})-[]->()-[]->(t) RETURN t.k AS t",
            ]
        )
    );
}

#[test]
fn a_prebound_relationship_list_pins_the_expansion() {
    // `r` is bound before the star: the walk must match that exact list,
    // never a cached accepted set from an unpinned entry
    let mut conn = geography(2);
    let pinned = rows(
        &mut conn,
        "MATCH (c:City {city:'Munich'})-[r:CITY_IN]->(:State)-[s:STATE_IN]->(:Country) \
         WITH c, [r, s] AS rels \
         MATCH (c)-[rels*2]->(co:Country) RETURN c.city AS city, co.country AS country",
    );
    let unpinned = rows(
        &mut conn,
        "MATCH (c:City {city:'Munich'})-[*2]->(co:Country) \
         RETURN c.city AS city, co.country AS country",
    );
    assert_eq!(pinned, unpinned);
}

#[test]
fn a_limit_halts_the_walk_and_returns_a_subset_of_the_full_answer() {
    let mut conn = geography(20);
    let all = rows(
        &mut conn,
        "MATCH (p:Person)-[:LIVES_IN]->(c:City)-[*1..2]->(co:Country) \
         RETURN p.age AS age, c.city AS city, co.country AS country",
    );
    for limit in [1usize, 7, 50] {
        let few = rows(
            &mut conn,
            &format!(
                "MATCH (p:Person)-[:LIVES_IN]->(c:City)-[*1..2]->(co:Country) \
                 RETURN p.age AS age, c.city AS city, co.country AS country LIMIT {limit}"
            ),
        );
        assert_eq!(few.len(), limit, "LIMIT {limit}");
        // each limited row is one of the full answer's rows (multiset)
        let mut pool = all.clone();
        for row in few {
            let at = pool
                .iter()
                .position(|r| *r == row)
                .unwrap_or_else(|| panic!("{row} not in the full answer"));
            pool.swap_remove(at);
        }
    }
}

#[test]
fn a_relationship_property_filter_in_the_star_answers_like_the_typed_chain() {
    let mut conn = connection();
    conn.query(
        "CREATE (a:C {k:'a'})-[:R {w:1}]->(m:S)-[:R {w:1}]->(x:T {k:'x'}),
                (a)-[:R {w:2}]->(m2:S)-[:R {w:1}]->(y:T {k:'y'}),
                (b:C {k:'b'})-[:R {w:1}]->(m)",
    )
    .unwrap();
    let star = rows(
        &mut conn,
        "UNWIND [1,2,3] AS i MATCH (c:C)-[*1..2 {w:1}]->(t:T) RETURN i, c.k AS c, t.k AS t",
    );
    let mut oracle = Vec::new();
    for i in [1, 2, 3] {
        oracle.extend(rows(
            &mut conn,
            &format!(
                "WITH {i} AS i MATCH (c:C)-[:R {{w:1}}]->()-[:R {{w:1}}]->(t:T) \
                 RETURN i, c.k AS c, t.k AS t"
            ),
        ));
    }
    oracle.sort();
    assert_eq!(star, oracle);
}
