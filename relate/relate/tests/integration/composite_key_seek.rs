//! A lookup that covers every key of a composite index plans one seek over
//! the whole key and answers what a label scan answers (ADR-0942): the map
//! form, the `WHERE` spellings, `$param` against a literal, a reversed
//! conjunct order and `MERGE` all land on one keyed-seek operator whose
//! details name the indexes read (a composite index as one `(x, y)` target,
//! separate single-property indexes each, joined by `INTERSECT`), PROFILE
//! counts the matches and nothing more, and each returns the rows an
//! unindexed evaluation returns.

use std::collections::BTreeMap;

use crate::common;

use common::fixtures::connection;
use common::plan::{find_node, plan};
use common::rows::count;
use relate::{Connection, Value};

/// The index layout a grid is built with: its DDL and the seek details a
/// complete `(x, y)` key narrates under it, stated once.
#[derive(Clone, Copy)]
enum Layout {
    /// One index per coordinate.
    Singles,
    /// One composite index over both coordinates.
    Composite,
}

impl Layout {
    const ALL: [Layout; 2] = [Layout::Singles, Layout::Composite];

    fn ddl(self) -> &'static [&'static str] {
        match self {
            Layout::Singles => &[
                "CREATE INDEX cell_x FOR (n:Cell) ON (n.x)",
                "CREATE INDEX cell_y FOR (n:Cell) ON (n.y)",
            ],
            Layout::Composite => &["CREATE INDEX cell_xy FOR (n:Cell) ON (n.x, n.y)"],
        }
    }

    /// The details line a complete `(x, y)` key narrates, whichever way the
    /// predicate was spelled (keys read in sorted order; a composite index
    /// names its own property order).
    fn details(self) -> &'static str {
        match self {
            Layout::Composite => "RANGE INDEX r:Cell(x, y)",
            Layout::Singles => "RANGE INDEX r:Cell(x) INTERSECT r:Cell(y)",
        }
    }

    fn names_key(self, details: &str) -> bool {
        details.contains(self.details())
    }
}

/// A 12 x 12 grid of `Cell`s, which share only one coordinate with a probed
/// key, so a seek on one property alone would over-answer.
fn grid() -> Connection {
    grid_with(Layout::Singles)
}

fn grid_with(layout: Layout) -> Connection {
    let mut conn = connection();
    for ddl in layout.ddl() {
        conn.query(ddl).unwrap();
    }
    conn.query(
        "UNWIND range(0, 11) AS x UNWIND range(0, 11) AS y \
         CREATE (:Cell {x: x, y: y, tag: x * 100 + y})",
    )
    .unwrap();
    conn
}

/// The keyed-seek node a PROFILE of `query` carries (either seek spelling).
fn seek_node<'a>(res: &'a relate::QueryResult, query: &str) -> &'a relate::PlanNode {
    let root = plan(res);
    find_node(root, "NodeByLabelSeek")
        .or_else(|| find_node(root, "NodeIndexSeek"))
        .unwrap_or_else(|| panic!("{query}: no seek operator in {root:?}"))
}

/// The seek operator the PROFILE tree carries for `query`, and its details.
fn seek_of(
    conn: &mut Connection,
    query: &str,
    params: BTreeMap<String, Value>,
) -> (String, String) {
    let res = conn
        .query_with_params(&format!("PROFILE {query}"), params)
        .unwrap();
    let node = seek_node(&res, query);
    (node.operator.clone(), node.details.clone())
}

fn assert_names_key(conn: &mut Connection, query: &str, layout: Layout) {
    let (operator, details) = seek_of(conn, query, BTreeMap::new());
    assert!(
        operator.ends_with("Seek"),
        "{query}: a seek operator, got {operator}"
    );
    assert!(
        layout.names_key(&details),
        "{query}: the details name the indexes read: {details}"
    );
}

#[test]
fn every_spelling_of_a_complete_key_plans_one_seek_over_the_whole_key() {
    for layout in Layout::ALL {
        assert_every_spelling_names_key(layout);
    }
}

fn assert_every_spelling_names_key(layout: Layout) {
    let mut conn = grid_with(layout);
    for query in [
        // base: the map form, row-bound values
        "UNWIND range(0, 11) AS i MATCH (r:Cell {x: i, y: 11 - i}) RETURN count(r)",
        // clause WHERE, both orders
        "UNWIND range(0, 11) AS i MATCH (r:Cell) WHERE r.x = i AND r.y = 11 - i RETURN count(r)",
        "UNWIND range(0, 11) AS i MATCH (r:Cell) WHERE r.y = 11 - i AND r.x = i RETURN count(r)",
        // inline WHERE
        "UNWIND range(0, 11) AS i MATCH (r:Cell WHERE r.x = i AND r.y = 11 - i) RETURN count(r)",
        // literals
        "MATCH (r:Cell {x: 3, y: 4}) RETURN count(r)",
        "MATCH (r:Cell) WHERE r.x = 3 AND r.y = 4 RETURN count(r)",
    ] {
        assert_names_key(&mut conn, query, layout);
    }
}

#[test]
fn a_parameter_and_a_literal_plan_the_same_seek() {
    for layout in Layout::ALL {
        let mut conn = grid_with(layout);
        let literal = seek_of(
            &mut conn,
            "MATCH (r:Cell) WHERE r.x = 3 AND r.y = 4 RETURN count(r)",
            BTreeMap::new(),
        );
        let params = BTreeMap::from([
            ("x".to_string(), Value::Int(3)),
            ("y".to_string(), Value::Int(4)),
        ]);
        let parameter = seek_of(
            &mut conn,
            "MATCH (r:Cell) WHERE r.x = $x AND r.y = $y RETURN count(r)",
            params,
        );
        assert_eq!(literal.0, parameter.0, "the same operator");
        assert_eq!(literal.1, parameter.1, "the same details");
        assert!(
            layout.names_key(&literal.1),
            "both name the indexes read: {literal:?} vs {parameter:?}"
        );
    }
}

#[test]
fn every_spelling_answers_what_an_unindexed_evaluation_answers() {
    let mut conn = grid();
    // `+ 0` hides the property from every index: the label scan is the oracle.
    let oracle = "UNWIND range(0, 11) AS i MATCH (r:Cell) \
                  WHERE r.x + 0 = i AND r.y + 0 = 11 - i RETURN count(r)";
    let want = count(&mut conn, oracle);
    assert_eq!(want, 12);
    for query in [
        "UNWIND range(0, 11) AS i MATCH (r:Cell {x: i, y: 11 - i}) RETURN count(r)",
        "UNWIND range(0, 11) AS i MATCH (r:Cell) WHERE r.x = i AND r.y = 11 - i RETURN count(r)",
        "UNWIND range(0, 11) AS i MATCH (r:Cell) WHERE r.y = 11 - i AND r.x = i RETURN count(r)",
        "UNWIND range(0, 11) AS i MATCH (r:Cell WHERE r.x = i AND r.y = 11 - i) RETURN count(r)",
    ] {
        assert_eq!(count(&mut conn, query), want, "{query}");
    }
}

#[test]
fn a_key_one_coordinate_off_answers_nothing_and_an_extra_filter_narrows() {
    let mut conn = grid();
    assert_eq!(
        count(&mut conn, "MATCH (r:Cell {x: 3, y: 99}) RETURN count(r)"),
        0
    );
    assert_eq!(
        count(
            &mut conn,
            "MATCH (r:Cell) WHERE r.x = 99 AND r.y = 3 RETURN count(r)"
        ),
        0
    );
    assert_eq!(
        count(
            &mut conn,
            "MATCH (r:Cell) WHERE r.x = 3 AND r.y = 4 AND r.tag = 304 RETURN count(r)"
        ),
        1
    );
    assert_eq!(
        count(
            &mut conn,
            "MATCH (r:Cell) WHERE r.x = 3 AND r.y = 4 AND r.tag = 0 RETURN count(r)"
        ),
        0
    );
}

#[test]
fn an_integral_float_and_a_superseded_value_answer_like_a_scan() {
    let mut conn = grid();
    // Cypher equality: 3 = 3.0.
    assert_eq!(
        count(&mut conn, "MATCH (r:Cell {x: 3.0, y: 4}) RETURN count(r)"),
        1
    );
    // Move one cell: the old key must stop matching, the new one match.
    conn.query("MATCH (r:Cell {x: 5, y: 5}) SET r.y = 50")
        .unwrap();
    assert_eq!(
        count(&mut conn, "MATCH (r:Cell {x: 5, y: 5}) RETURN count(r)"),
        0
    );
    assert_eq!(
        count(&mut conn, "MATCH (r:Cell {x: 5, y: 50}) RETURN count(r)"),
        1
    );
    assert_eq!(
        count(
            &mut conn,
            "MATCH (r:Cell) WHERE r.x = 5 AND r.y = 50 RETURN count(r)"
        ),
        1
    );
}

#[test]
fn a_null_bound_answers_nothing() {
    let mut conn = grid();
    assert_eq!(
        count(
            &mut conn,
            "WITH null AS n MATCH (r:Cell) WHERE r.x = 3 AND r.y = n RETURN count(r)"
        ),
        0
    );
}

#[test]
fn merge_on_a_complete_key_matches_then_creates() {
    let mut conn = grid();
    let before = count(&mut conn, "MATCH (r:Cell) RETURN count(r)");
    conn.query("MERGE (r:Cell {x: 3, y: 4})").unwrap();
    assert_eq!(count(&mut conn, "MATCH (r:Cell) RETURN count(r)"), before);
    conn.query("MERGE (r:Cell {x: 3, y: 400})").unwrap();
    assert_eq!(
        count(&mut conn, "MATCH (r:Cell) RETURN count(r)"),
        before + 1
    );
    conn.query("MERGE (r:Cell {x: 3, y: 400})").unwrap();
    assert_eq!(
        count(&mut conn, "MATCH (r:Cell) RETURN count(r)"),
        before + 1
    );
}

/// The seek operator's PROFILE rows and db hits for `query`.
fn seek_metrics(conn: &mut Connection, query: &str) -> (u64, u64) {
    let res = conn.query(&format!("PROFILE {query}")).unwrap();
    let metrics = common::plan::metrics(seek_node(&res, query))
        .unwrap_or_else(|| panic!("{query}: a PROFILE seek stamps metrics"));
    (
        metrics
            .rows
            .unwrap_or_else(|| panic!("{query}: the seek counts rows")),
        metrics.db_hits,
    )
}

#[test]
fn a_complete_key_profiles_the_matches_and_reads_no_more() {
    // 12 cells share x = 3 and 12 share y = 4: the key matches one, and a
    // seek on one property alone (or a bucket built whole) would read 12.
    for layout in Layout::ALL {
        let mut conn = grid_with(layout);
        for query in [
            "MATCH (r:Cell {x: 3, y: 4}) RETURN count(r)",
            "MATCH (r:Cell) WHERE r.x = 3 AND r.y = 4 RETURN count(r)",
            "MATCH (r:Cell) WHERE r.y = 4 AND r.x = 3 RETURN count(r)",
        ] {
            assert_eq!(seek_metrics(&mut conn, query), (1, 1), "{query}");
        }
    }
}

#[test]
fn merge_narrates_the_indexes_its_match_reads() {
    for layout in Layout::ALL {
        let mut conn = grid_with(layout);
        let res = conn.query("EXPLAIN MERGE (r:Cell {x: 3, y: 4})").unwrap();
        let merge = find_node(plan(&res), "Merge").expect("a Merge operator");
        assert!(
            layout.names_key(&merge.details),
            "the Merge details name the indexes read: {}",
            merge.details
        );
    }
}

#[test]
fn a_complete_key_is_estimated_below_its_smallest_term() {
    // 12 cells share x = 3 and 12 share y = 4: a seek priced at one term
    // alone claims 12 rows; the key's joint estimate is lower (144 cells,
    // two 1/12 selectivities backed off: 4), whatever the spelling.
    for layout in Layout::ALL {
        let mut conn = grid_with(layout);
        for query in [
            "MATCH (r:Cell {x: 3, y: 4}) RETURN count(r)",
            "MATCH (r:Cell) WHERE r.x = 3 AND r.y = 4 RETURN count(r)",
            "MATCH (r:Cell) WHERE r.y = 4 AND r.x = 3 RETURN count(r)",
        ] {
            let res = conn.query(&format!("EXPLAIN {query}")).unwrap();
            let rows = seek_node(&res, query)
                .estimated_rows()
                .unwrap_or_else(|| panic!("{query}: the seek carries an estimate"));
            assert!((1..12).contains(&rows), "{query}: estimated {rows} rows");
            // The joint count is modelled: a statistic, never a measurement.
            assert_eq!(
                seek_node(&res, query).estimate.map(|e| e.provenance),
                Some(relate_model::wire::EstimateProvenance::Statistic),
                "{query}"
            );
        }
    }
}
