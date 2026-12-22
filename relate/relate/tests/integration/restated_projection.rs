//! Integration tests for restated non-aggregating grouping expressions in
//! implicit-grouping and `DISTINCT` `WITH`/`RETURN` `ORDER BY` and `WHERE`
//! subclauses.

use relate::{Database, Value};

fn seed_knows_people(c: &mut relate::Connection) {
    c.execute(
        "CREATE (a:Person {name: 'A'}), (b:Person {name: 'A'}), (d:Person {name: 'B'}), \
                (x:Other), (y:Other), (z:Other), \
                (a)-[:KNOWS]->(x), (a)-[:KNOWS]->(y), (a)-[:KNOWS]->(z), \
                (b)-[:KNOWS]->(x), (b)-[:KNOWS]->(y), \
                (d)-[:KNOWS]->(x)",
    )
    .unwrap();
}

#[test]
fn restated_pattern_comprehension_filters_aggregating_and_having_with() {
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    seed_knows_people(&mut c);

    // Implicit grouping + restated correlated pattern comprehension in WHERE
    // (Pattern2 [18]).
    let r = c
        .query(
            "MATCH (n:Person) \
             WITH size([(n)-[:KNOWS]->(m) | 1]) AS s, count(*) AS c \
               WHERE size([(n)-[:KNOWS]->(m) | 1]) > 1 \
             RETURN s, c ORDER BY s",
        )
        .unwrap();
    assert_eq!(
        r.rows,
        vec![
            vec![Value::Int(2), Value::Int(1)],
            vec![Value::Int(3), Value::Int(1)],
        ]
    );

    // Mixed HAVING aggregate + restated complex grouping expression in WHERE.
    let r = c
        .query(
            "MATCH (n:Person) \
             WITH n.name AS name, size([(n)-[:KNOWS]->(m) | 1]) AS s, count(*) AS c \
               WHERE size([(n)-[:KNOWS]->(m) | 1]) >= 2 AND count(*) = 1 \
             RETURN name, s, c ORDER BY s",
        )
        .unwrap();
    assert_eq!(
        r.rows,
        vec![
            vec![Value::String("A".into()), Value::Int(2), Value::Int(1)],
            vec![Value::String("A".into()), Value::Int(3), Value::Int(1)],
        ]
    );
}

#[test]
fn restated_pattern_comprehension_filters_distinct_and_orders_composite_key() {
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    seed_knows_people(&mut c);

    let r = c
        .query(
            "MATCH (n:Person) \
             WITH DISTINCT size([(n)-[:KNOWS]->(m) | 1]) AS s \
               WHERE size([(n)-[:KNOWS]->(m) | 1]) >= 2 \
             RETURN s ORDER BY s",
        )
        .unwrap();
    assert_eq!(r.rows, vec![vec![Value::Int(2)], vec![Value::Int(3)]]);

    let r = c
        .query(
            "MATCH (n:Person) \
             WITH size([(n)-[:KNOWS]->(m) | 1]) AS s, count(*) AS c \
               ORDER BY size([(n)-[:KNOWS]->(m) | 1]) + 1 DESC \
             RETURN s, c",
        )
        .unwrap();
    assert_eq!(
        r.rows,
        vec![
            vec![Value::Int(3), Value::Int(1)],
            vec![Value::Int(2), Value::Int(1)],
            vec![Value::Int(1), Value::Int(1)],
        ]
    );
}

#[test]
fn restated_arithmetic_grouping_key_filters_folded_aggregate_with() {
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    c.execute("CREATE (:Item {v: 1}), (:Item {v: 1}), (:Item {v: 5})")
        .unwrap();

    let r = c
        .query(
            "MATCH (n:Item) \
             WITH n.v + 10 AS k, count(*) AS c \
               WHERE n.v + 10 > 12 \
             RETURN k, c",
        )
        .unwrap();
    assert_eq!(r.rows, vec![vec![Value::Int(15), Value::Int(1)]]);
}

#[test]
fn unrelated_exists_and_explicit_group_by_keep_fresh_post_aggregation_scope() {
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    seed_knows_people(&mut c);

    let r = c
        .query(
            "MATCH (n:Person) \
             WITH n.name AS g, count(*) AS c \
               WHERE EXISTS { MATCH (n:Other) RETURN n } \
             RETURN g, c ORDER BY g",
        )
        .unwrap();
    assert_eq!(
        r.rows,
        vec![
            vec![Value::String("A".into()), Value::Int(2)],
            vec![Value::String("B".into()), Value::Int(1)],
        ]
    );

    let r = c
        .query(
            "MATCH (n:Person) \
             WITH n.name AS g, count(*) AS c GROUP BY n.name \
               WHERE g = 'A' \
             RETURN g, c",
        )
        .unwrap();
    assert_eq!(r.rows, vec![vec![Value::String("A".into()), Value::Int(2)]]);
}
