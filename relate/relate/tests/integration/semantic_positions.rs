//! ADR-0867: every semantic rejection's position, against what the reference
//! engine (Neo4j 2026.09) prints for the same statement. Four tables:
//!
//! - `LOCATED` — Relate's position equals the reference's;
//! - `DEVIATIONS` — both locate, at different tokens (Relate's, then the
//!   reference's, recorded rather than guessed at);
//! - `UNLOCATED` — the reference prints no position, and neither do we;
//! - `GAPS` — the reference locates and a layer below the front end
//!   (planner, executor) raises the rule without a span; a gap that gets
//!   closed fails here until it moves to `LOCATED`.
//!
//! The reference positions were taken live with `cypher-shell --error-format
//! legacy`; `(line, column, offset)` are 1-based line and column.

use crate::common;
use common::fixtures::connection;

type Position = (usize, usize, usize);

fn position(statement: &str) -> Option<Position> {
    let mut conn = connection();
    let error = conn
        .query(statement)
        .expect_err(&format!("`{statement}` must be rejected"));
    error.position().map(|p| (p.line, p.column, p.offset))
}

/// `(statement, line, column, offset)` — the reference's position.
const LOCATED: &[(&str, usize, usize, usize)] = &[
    (r#"CALL db.labels() YIELD *  RETURN 1"#, 1, 1, 0),
    (
        r#"CALL db.labels() YIELD label RETURN count(label) + label"#,
        1,
        52,
        51,
    ),
    (
        r#"CALL { RETURN 1 AS x } CALL { RETURN 2 AS x } RETURN x"#,
        1,
        43,
        42,
    ),
    (r#"CALL { RETURN 1 AS x } RETURN 1 AS x, 2 AS x"#, 1, 44, 43),
    (r#"CALL { RETURN 1 AS x } RETURN x, y"#, 1, 34, 33),
    (r#"CREATE (a WHERE (a.x))"#, 1, 19, 18),
    (r#"CREATE (a WHERE -a.x)"#, 1, 17, 16),
    (r#"CREATE (a WHERE CASE WHEN a THEN 1 END)"#, 1, 17, 16),
    (r#"CREATE (a WHERE NOT a.x)"#, 1, 17, 16),
    (r#"CREATE (a WHERE [1,2])"#, 1, 17, 16),
    (r#"CREATE (a WHERE [x IN a | x])"#, 1, 17, 16),
    (r#"CREATE (a WHERE a % 2)"#, 1, 19, 18),
    (r#"CREATE (a WHERE a * 2)"#, 1, 19, 18),
    (r#"CREATE (a WHERE a - 2)"#, 1, 19, 18),
    (r#"CREATE (a WHERE a =~ 'x')"#, 1, 19, 18),
    (r#"CREATE (a WHERE a CONTAINS 1)"#, 1, 19, 18),
    (r#"CREATE (a WHERE a IS :: INTEGER)"#, 1, 19, 18),
    (r#"CREATE (a WHERE a IS NOT NULL)"#, 1, 19, 18),
    (r#"CREATE (a WHERE a || 'x')"#, 1, 19, 18),
    (r#"CREATE (a WHERE a.x + 1 > 2)"#, 1, 25, 24),
    (r#"CREATE (a WHERE a.x < 1 < 2)"#, 1, 21, 20),
    (r#"CREATE (a WHERE a.x = 1 AND a.y = 2)"#, 1, 25, 24),
    (r#"CREATE (a WHERE a.x = 1)"#, 1, 21, 20),
    (r#"CREATE (a WHERE a.x > 1)"#, 1, 21, 20),
    (r#"CREATE (a WHERE a.x IN [1])"#, 1, 21, 20),
    (r#"CREATE (a WHERE a.x IS NULL)"#, 1, 21, 20),
    (r#"CREATE (a WHERE a.x OR a.y)"#, 1, 21, 20),
    (r#"CREATE (a WHERE a.x STARTS WITH 'x')"#, 1, 21, 20),
    (r#"CREATE (a WHERE a.x XOR a.y)"#, 1, 21, 20),
    (r#"CREATE (a WHERE a.x ^ 2)"#, 1, 21, 20),
    (r#"CREATE (a WHERE a.x(1))"#, 1, 17, 16),
    (r#"CREATE (a WHERE a.x)"#, 1, 18, 17),
    (r#"CREATE (a WHERE a.x.y)"#, 1, 20, 19),
    (r#"CREATE (a WHERE a:L)"#, 1, 18, 17),
    (r#"CREATE (a WHERE a:L:M)"#, 1, 18, 17),
    (r#"CREATE (a WHERE a[0..1])"#, 1, 18, 17),
    (r#"CREATE (a WHERE a[0])"#, 1, 18, 17),
    (r#"CREATE (a WHERE f(a))"#, 1, 17, 16),
    (r#"CREATE (a WHERE true)"#, 1, 17, 16),
    (r#"CREATE (a {x: a.y})"#, 1, 15, 14),
    (r#"CREATE (a {x: b})"#, 1, 15, 14),
    (r#"CREATE (a)((b)-[:R]->(c))+"#, 1, 11, 10),
    (r#"CREATE (a), (a)"#, 1, 14, 13),
    (r#"CREATE (a)-[:R]->(b {x: a.y})"#, 1, 25, 24),
    (r#"CREATE (a)-[r:A WHERE r.x > 1]->(b)"#, 1, 27, 26),
    (r#"CREATE (a)-[r:A*2..3]->(b)"#, 1, 11, 10),
    (r#"CREATE (a)-[r:A*]->(b)"#, 1, 11, 10),
    (r#"CREATE (a)-[r:A]-(b)"#, 1, 11, 10),
    (r#"CREATE (a)-[r:A|B]->(b)"#, 1, 11, 10),
    (r#"CREATE (a)-[r:T]->(a), (b)-[r:T]->(b)"#, 1, 29, 28),
    (r#"CREATE (a)-[r]->(b)"#, 1, 11, 10),
    (r#"CREATE ALL SHORTEST (a)-[:R]->(b)"#, 1, 8, 7),
    (r#"CREATE ANY (a)-[:R]->(b)"#, 1, 8, 7),
    (r#"CREATE WALK (a)-[:R]->(b)"#, 1, 8, 7),
    (r#"CREATE shortestPath((a)-[:R]->(b))"#, 1, 8, 7),
    (r#"FINISH RETURN 1"#, 1, 1, 0),
    (
        r#"FOREACH (x IN [1] | CREATE (n) UNWIND [1] AS y)"#,
        1,
        32,
        31,
    ),
    (r#"FOREACH (x IN [1] | MATCH (n))"#, 1, 21, 20),
    (r#"FOREACH (x IN [1] | RETURN x)"#, 1, 21, 20),
    (
        r#"LOAD CSV FROM 'x' AS row UNWIND [1] AS row RETURN row"#,
        1,
        40,
        39,
    ),
    (r#"MATCH ()-[r]->() CREATE ()-[r:T]->()"#, 1, 29, 28),
    (r#"MATCH (a $p) RETURN a"#, 1, 10, 9),
    (r#"MATCH (a) CREATE (a)"#, 1, 19, 18),
    (r#"MATCH (a) CREATE (a:L)"#, 1, 19, 18),
    (
        r#"MATCH (a) RETURN shortestPath((a)-[r {x: 1}]->(b))"#,
        1,
        18,
        17,
    ),
    (r#"MATCH (a)-[r $p]->(b) RETURN a"#, 1, 14, 13),
    (r#"MATCH (a)-[r:A* WHERE r.x > 1]->(b) RETURN 1"#, 1, 27, 26),
    (
        r#"MATCH (n) CALL (n) { RETURN 1 AS n } RETURN n"#,
        1,
        34,
        33,
    ),
    (
        r#"MATCH (n) CALL db.labels() YIELD label AS n RETURN n"#,
        1,
        43,
        42,
    ),
    (
        r#"MATCH (n) CALL { MATCH (n) RETURN n } RETURN n"#,
        1,
        35,
        34,
    ),
    (r#"MATCH (n) CALL { WITH n RETURN n } RETURN n"#, 1, 32, 31),
    (r#"MATCH (n) DELETE 'a'"#, 1, 18, 17),
    (r#"MATCH (n) DELETE 1"#, 1, 18, 17),
    (r#"MATCH (n) DELETE inf"#, 1, 18, 17),
    (r#"MATCH (n) DELETE n.a + 1"#, 1, 22, 21),
    (r#"MATCH (n) FINISH UNION RETURN 1"#, 1, 18, 17),
    (
        r#"MATCH (n) MERGE (m {x: EXISTS { MATCH (k) }})"#,
        1,
        24,
        23,
    ),
    (r#"MATCH (n) RETURN (n)-->()"#, 1, 18, 17),
    (r#"MATCH (n) RETURN DISTINCT n.a ORDER BY n.b"#, 1, 40, 39),
    (r#"MATCH (n) RETURN collect(n.a, 1)"#, 1, 18, 17),
    (
        r#"MATCH (n) RETURN count(*) ORDER BY n.a + count(*)"#,
        1,
        36,
        35,
    ),
    (r#"MATCH (n) RETURN count(n) + n.b AS x"#, 1, 29, 28),
    (r#"MATCH (n) RETURN count(n) AS c ORDER BY n.a"#, 1, 41, 40),
    (r#"MATCH (n) RETURN n LIMIT 'a'"#, 1, 26, 25),
    (r#"MATCH (n) RETURN n ORDER BY m"#, 1, 29, 28),
    (r#"MATCH (n) RETURN n SKIP (n)-->()"#, 1, 25, 24),
    (r#"MATCH (n) RETURN n SKIP -1"#, 1, 25, 24),
    (r#"MATCH (n) RETURN n SKIP 1 LIMIT 1 ORDER BY n"#, 1, 11, 10),
    (r#"MATCH (n) RETURN n.a AS x, n.b AS x"#, 1, 35, 34),
    (r#"MATCH (n) RETURN n.a ORDER BY count(*)"#, 1, 31, 30),
    (r#"MATCH (n) RETURN size((n)-->())"#, 1, 23, 22),
    (r#"MATCH (n) RETURN sum(1, 2)"#, 1, 18, 17),
    (r#"MATCH (n) SET n += 1"#, 1, 20, 19),
    (r#"MATCH (n) SET n += [1]"#, 1, 20, 19),
    (r#"MATCH (n) SET n = 'a'"#, 1, 19, 18),
    (r#"MATCH (n) UNWIND [1] AS n RETURN n"#, 1, 25, 24),
    (r#"MATCH (n) USING INDEX n:L(p) RETURN n"#, 1, 11, 10),
    (r#"MATCH (n) WHERE (n) RETURN n"#, 1, 18, 17),
    (r#"MATCH (n) WHERE (n)-[:R]->() AND 1 RETURN n"#, 1, 34, 33),
    (r#"MATCH (n) WHERE size((n)-->()) > 1 RETURN n"#, 1, 22, 21),
    (
        r#"MATCH (n) WITH DISTINCT n.a AS a ORDER BY n.b RETURN a"#,
        1,
        43,
        42,
    ),
    (r#"MATCH (n) WITH n AS m RETURN n"#, 1, 30, 29),
    (
        r#"MATCH (n) WITH n.a AS a MERGE (m {x: COUNT { (n) }})"#,
        1,
        38,
        37,
    ),
    (r#"MATCH (n) WITH n.a AS a RETURN n"#, 1, 32, 31),
    (
        r#"MATCH (n) WITH n.a AS a, count(*) AS c RETURN a, c, n"#,
        1,
        53,
        52,
    ),
    (r#"MATCH (n:L) USING INDEX m:L(p) RETURN n"#, 1, 25, 24),
    (r#"MATCH (n:L) USING INDEX n:L(p) RETURN n"#, 1, 13, 12),
    (
        r#"MATCH ANY SHORTEST ((p = (:A)--(:B))+) RETURN p"#,
        1,
        22,
        21,
    ),
    (
        r#"MATCH REPEATABLE ELEMENTS ANY ((a)-[r]->(b) WHERE r.z = c.z), (c)-[s]->(d) RETURN 1"#,
        1,
        57,
        56,
    ),
    (
        r#"MATCH REPEATABLE ELEMENTS ANY (a)-[r]->(b)-[s]->(c), (x)-[r]->(y) RETURN 1"#,
        1,
        59,
        58,
    ),
    (
        r#"MATCH REPEATABLE ELEMENTS ANY SHORTEST (a)-[r]->(b), (c)-[r]->(d) RETURN 1"#,
        1,
        59,
        58,
    ),
    (
        r#"MATCH p = ((:A)-->+(:B) WHERE length(p) > 1) RETURN p"#,
        1,
        7,
        6,
    ),
    (
        r#"MATCH p = shortestPath((a)-[*1000000]->(b)) RETURN p"#,
        1,
        30,
        29,
    ),
    (r#"MATCH shortestPath((a)) RETURN 1"#, 1, 7, 6),
    (
        r#"MATCH shortestPath((a)-[*2..3]->(b)) RETURN 1"#,
        1,
        26,
        25,
    ),
    (
        r#"MATCH shortestPath((a)-[:R]->(b)-[:S]->(c)) RETURN 1"#,
        1,
        7,
        6,
    ),
    (
        r#"MATCH shortestPath((a)-[r {x: 1}]->(b)) RETURN 1"#,
        1,
        7,
        6,
    ),
    (r#"MERGE (a $p)"#, 1, 10, 9),
    (r#"MERGE (a WHERE a.x > 1)"#, 1, 20, 19),
    (r#"MERGE (a)((b)-[:R]->(c))+"#, 1, 10, 9),
    (r#"MERGE (a)-[r:A WHERE r.x > 1]->(b)"#, 1, 26, 25),
    (r#"MERGE (a)-[r:A*]->(b)"#, 1, 10, 9),
    (r#"MERGE (a)-[r:A|B]->(b)"#, 1, 10, 9),
    (r#"MERGE (a)-[r]->(b)"#, 1, 10, 9),
    (r#"MERGE shortestPath((a)-[:R]->(b))"#, 1, 7, 6),
    (r#"RETURN 'a' * 2"#, 1, 8, 7),
    (r#"RETURN (1 + 2) - true"#, 1, 18, 17),
    (r#"RETURN 1 + 2 AND true"#, 1, 10, 9),
    (r#"RETURN 1 - true"#, 1, 12, 11),
    (r#"RETURN 1 =~ 'a'"#, 1, 8, 7),
    (r#"RETURN 1 > 'a' AND 2"#, 1, 20, 19),
    (r#"RETURN 1 AND 2"#, 1, 8, 7),
    (r#"RETURN 1 AND true"#, 1, 8, 7),
    (r#"RETURN 1 AS a, 2 AS a"#, 1, 21, 20),
    (r#"RETURN 1 AS x ORDER BY y"#, 1, 24, 23),
    (
        r#"RETURN 1 AS x UNION ALL RETURN 2 AS x UNION RETURN 3 AS x"#,
        1,
        39,
        38,
    ),
    (
        r#"RETURN 1 AS x UNION RETURN 2 AS x UNION ALL RETURN 3 AS x"#,
        1,
        35,
        34,
    ),
    (r#"RETURN 1 AS x UNION RETURN 2 AS y"#, 1, 15, 14),
    (r#"RETURN 1 IN 1"#, 1, 13, 12),
    (r#"RETURN 1 IN [1] AND 2"#, 1, 21, 20),
    (r#"RETURN 1 UNION RETURN 2 AS x"#, 1, 10, 9),
    (r#"RETURN 5 % 'a'"#, 1, 12, 11),
    (r#"RETURN NOT (1 + 2)"#, 1, 15, 14),
    (r#"RETURN NOT 1"#, 1, 12, 11),
    (r#"RETURN [1] AND true"#, 1, 8, 7),
    (r#"RETURN abs('a')"#, 1, 12, 11),
    (r#"RETURN any(x IN 1 WHERE x)"#, 1, 17, 16),
    (r#"RETURN left('a', 'b')"#, 1, 18, 17),
    (r#"RETURN nodes(1)"#, 1, 14, 13),
    (r#"RETURN nonexistentFn(1)"#, 1, 8, 7),
    (r#"RETURN reduce(a = 0, x IN ['a'] | x + 1)"#, 1, 37, 36),
    (r#"RETURN reduce(a = 0, x IN [1,2] | a + 'x')"#, 1, 37, 36),
    (r#"RETURN replace('a', 'b', 'c', -1)"#, 1, 31, 30),
    (r#"RETURN size(1)"#, 1, 13, 12),
    (r#"RETURN true - 1"#, 1, 8, 7),
    (r#"RETURN vector([1], 0, INTEGER)"#, 1, 20, 19),
    (r#"RETURN vector(true, 2, INTEGER)"#, 1, 15, 14),
    (r#"SHOW CONSTRAINTS YIELD name AS a, type AS a"#, 1, 43, 42),
    (r#"SHOW DATABASES YIELD foo"#, 1, 22, 21),
    (r#"SHOW FUNCTIONS RETURN 1"#, 1, 1, 0),
    (r#"SHOW FUNCTIONS YIELD foo"#, 1, 22, 21),
    (
        r#"SHOW FUNCTIONS YIELD name RETURN name MATCH (n) RETURN n"#,
        1,
        27,
        26,
    ),
    (r#"SHOW INDEXES YIELD foo"#, 1, 20, 19),
    (r#"SHOW SETTINGS YIELD foo"#, 1, 21, 20),
    (r#"SHOW TRANSACTIONS YIELD foo"#, 1, 25, 24),
    (r#"UNWIND [1] AS x UNWIND [2] AS x RETURN x"#, 1, 31, 30),
    (r#"USE neo4j MATCH (n) USE neo4j RETURN n"#, 1, 21, 20),
    (r#"WITH 1 AS a, 2 AS a RETURN a"#, 1, 19, 18),
    (r#"WITH 1 RETURN 1"#, 1, 6, 5),
];

/// `(statement, ours, the reference's)`.
const DEVIATIONS: &[(&str, Position, Position)] = &[
    (
        r#"CALL db.labels() YIELD label, label RETURN label"#,
        (1, 31, 30),
        (1, 24, 23),
    ),
    (
        r#"CALL { WHEN true THEN RETURN 1 AS x } RETURN x"#,
        (1, 1, 0),
        (1, 8, 7),
    ),
    (
        r#"CREATE (a WHERE a.x STARTS WITH 'a' AND 1)"#,
        (1, 41, 40),
        (1, 37, 36),
    ),
    (
        r#"MATCH (a)-[r:A|!B*]->(b) RETURN 1"#,
        (1, 14, 13),
        (1, 15, 14),
    ),
    (
        r#"MATCH (n) CALL () { WITH n RETURN n } RETURN 1"#,
        (1, 26, 25),
        (1, 35, 34),
    ),
    (r#"MATCH (n) RETURN n LIMIT n.a"#, (1, 27, 26), (1, 26, 25)),
    (r#"RETURN [1] + 1 - true"#, (1, 18, 17), (1, 12, 11)),
    (
        r#"RETURN all(x IN ['a'] WHERE x % 2 = 0)"#,
        (1, 8, 7),
        (1, 29, 28),
    ),
    (r#"RETURN vector([1], 2, FOO)"#, (1, 8, 7), (1, 23, 22)),
    (
        r#"RETURN vector([true], 2, INTEGER)"#,
        (1, 16, 15),
        (1, 15, 14),
    ),
    (
        r#"CREATE (n) CALL { CREATE (m) } IN TRANSACTIONS"#,
        (1, 1, 0),
        (1, 12, 11),
    ),
];

/// `(statement, why)`.
const UNLOCATED: &[(&str, &str)] = &[
    (
        r#"ALTER DATABASE neo4j SET ACCESS READ ONLY"#,
        r#"the reference prints no position"#,
    ),
    (
        r#"CALL db.nonexistent()"#,
        r#"the reference prints no position"#,
    ),
    (
        r#"CREATE ALIAS a FOR DATABASE neo4j"#,
        r#"the reference prints no position"#,
    ),
    (
        r#"CREATE DATABASE foo"#,
        r#"the reference prints no position"#,
    ),
    (
        r#"CREATE INDEX FOR (n:L) ON (n.p, n.q) OPTIONS {indexConfig: {`a`: 1}}"#,
        r#"the reference prints no position"#,
    ),
    (r#"CREATE ROLE r"#, r#"the reference prints no position"#),
    (
        r#"CREATE USER u SET PASSWORD 'x'"#,
        r#"the reference prints no position"#,
    ),
    (
        r#"CREATE VECTOR INDEX FOR (n:L) ON (n.p) OPTIONS {indexConfig: {`vector.dimensions`: 0, `vector.similarity_function`: 'cosine'}}"#,
        r#"the reference prints no position"#,
    ),
    (
        r#"DROP DATABASE neo4j"#,
        r#"the reference prints no position"#,
    ),
    (
        r#"GRANT MATCH {*} ON GRAPH * TO r"#,
        r#"the reference prints no position"#,
    ),
    (
        r#"START DATABASE neo4j"#,
        r#"the reference prints no position"#,
    ),
    (
        r#"USE nonexistent MATCH (n) RETURN n"#,
        r#"the reference prints no position"#,
    ),
    (
        r#"USE system MATCH (n) RETURN n"#,
        r#"the reference prints no position"#,
    ),
];

/// `(statement, the reference's position)`: raised below the front end.
const GAPS: &[(&str, usize, usize, usize)] = &[
    (r#"CALL db.labels() YIELD foo"#, 1, 24, 23),
    (r#"CALL { MATCH (n) } RETURN 1"#, 1, 8, 7),
    (r#"CREATE (n) WITH n"#, 1, 12, 11),
    (
        r#"MATCH (a) RETURN shortestPath((a)-[:R*]->(b))"#,
        1,
        43,
        42,
    ),
    (r#"MATCH (n)"#, 1, 1, 0),
    (
        r#"MATCH (n) CALL { WITH n RETURN count(n) AS c } IN TRANSACTIONS OF 0 ROWS RETURN c"#,
        1,
        67,
        66,
    ),
    (
        r#"MATCH (n) CALL { WITH n SET n.a = 1 } IN TRANSACTIONS OF -1 ROWS"#,
        1,
        58,
        57,
    ),
    (
        r#"MATCH (n) CALL { WITH n SET n.a = 1 } IN TRANSACTIONS REPORT STATUS AS n"#,
        1,
        55,
        54,
    ),
    (r#"MATCH (n) DELETE [n]"#, 1, 18, 17),
    (r#"MATCH (n) RETURN n SKIP count(*)"#, 1, 25, 24),
    (r#"MATCH (n) RETURN n.a, count(*) + n.b"#, 1, 34, 33),
    (r#"MATCH (n) WHERE 1 RETURN n"#, 1, 17, 16),
    (r#"MATCH (n) WHERE count(*) > 1 RETURN n"#, 1, 17, 16),
    (r#"MATCH (n) WITH n"#, 1, 11, 10),
    (r#"RETURN *"#, 1, 1, 0),
    (r#"RETURN -true"#, 1, 9, 8),
    (r#"RETURN CASE WHEN 1 THEN 2 END"#, 1, 18, 17),
    (r#"RETURN [1,2][true]"#, 1, 14, 13),
    (r#"RETURN [x IN 1 | x]"#, 1, 14, 13),
    (r#"RETURN date('x', 1, 2)"#, 1, 8, 7),
    (r#"RETURN length()"#, 1, 8, 7),
    (r#"RETURN {a: 1}['a'][1]"#, 1, 14, 13),
    (r#"SHOW FUNCTIONS YIELD name MATCH (n)"#, 1, 27, 26),
    (r#"WITH {a: 1} AS m RETURN m.a AND true"#, 1, 26, 25),
];

#[test]
fn located_rules_match_the_reference_position() {
    let mut wrong = Vec::new();
    for &(statement, line, column, offset) in LOCATED {
        if position(statement) != Some((line, column, offset)) {
            wrong.push(format!(
                "{statement}: ours {:?}, reference {:?}",
                position(statement),
                (line, column, offset)
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn recorded_deviations_stay_what_they_are() {
    for &(statement, ours, reference) in DEVIATIONS {
        assert_ne!(ours, reference, "{statement}: not a deviation");
        assert_eq!(position(statement), Some(ours), "{statement}");
    }
}

#[test]
fn rules_the_reference_does_not_locate_stay_unlocated() {
    for &(statement, why) in UNLOCATED {
        assert_eq!(position(statement), None, "{statement}: {why}");
    }
}

#[test]
fn gaps_stay_unlocated_until_they_are_closed() {
    for &(statement, line, column, offset) in GAPS {
        assert_eq!(
            position(statement),
            None,
            "{statement} is now located: move it to LOCATED with the reference's \
             ({line}, {column}, {offset})"
        );
    }
}

/// Parse errors are located like any other (ADR-0800, ADR-0824): the token the
/// parser stopped at, or, at end of input, the point just past the last token.
/// These are Relate's own positions, not reference-checked.
///
/// `(statement, line, column, offset)`.
const PARSE_ERRORS: &[(&str, usize, usize, usize)] = &[
    // a token no rule accepts, mid-input
    ("MATCH (n RETURN n", 1, 10, 9),
    ("RETRN 1", 1, 1, 0),
    // the same on a later line of a multi-line statement
    ("MATCH (n)\nRETURN n,\n  RETRN 2", 3, 9, 28),
    // a rule the parser raises itself is located at the parser's cursor when
    // it raises it (here the `]` after the duplicate), not at the offending
    // item; the reference prints no position for this one
    (
        "CREATE FULLTEXT INDEX FOR (n:L) ON EACH [n.p, n.p]",
        1,
        51,
        50,
    ),
    // end of input: just past the last token, never "line 0"
    ("MATCH (n) RETURN", 1, 17, 16),
    ("RETURN 1,\n  2 +", 2, 6, 15),
    ("MATCH (n)\nRETURN n ORDER BY", 2, 18, 27),
];

#[test]
fn parse_errors_carry_the_position_of_the_offending_token() {
    for &(statement, line, column, offset) in PARSE_ERRORS {
        assert_eq!(
            position(statement),
            Some((line, column, offset)),
            "{statement:?}"
        );
    }
}

#[test]
fn an_end_of_input_parse_error_never_prints_a_line_zero_position() {
    for &(statement, ..) in PARSE_ERRORS {
        let mut conn = connection();
        let text = conn.query(statement).unwrap_err().to_string();
        assert!(!text.contains("line 0"), "{statement:?}: {text}");
        assert!(!text.contains(" at line "), "{statement:?}: {text}");
    }
}
