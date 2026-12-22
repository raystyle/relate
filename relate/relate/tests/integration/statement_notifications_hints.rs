//! The 01N31/01N30 planner-hint notifications' integration tests
//! (statement_notifications' hints module): an index hint no catalog node
//! index can serve, and every join hint (the planner never fulfils one),
//! verified against live Neo4j 2026.10.1 (probed 2026-11-07). Split from
//! `statement_notifications.rs` to keep both files under the 1k ceiling.
//! The hints' end-to-end execution pins live here too — this file is the
//! hints' integration home: a hinted query must ride the engine whole
//! (the TEXT INDEX spelling's live-verified contract).

use crate::common;

// `notifications_of_kind` is the shared filter these tests assert through:
// Relate is allowed to warn more than Neo4j (LABS-710), so an exact-list
// assertion would pin the extra coverage as if it were the contract; the
// hint kinds are what these tests pin.
use common::fixtures::connection;
use common::rows::{has_notification, kinds, notifications_of_kind, run, scalar_one};
use common::values::{int, string};
use relate_model::wire::NotificationKind;

/// The index-hint rule: a hint with no catalog index on its label warns
/// 01N31 with the live text naming the hinted index, an existing covering
/// index suppresses, and each hint of a multi-hint statement warns on its
/// own.
#[test]
fn index_hint_notification_fires_and_suppresses() {
    let mut conn = connection();
    // Fire: no index serves the hint — one row per hint spelling, the
    // 01N31 text naming the hint as written (the range-, text-, and
    // point-typed kinds ride the same rule and the same serving logic).
    for (query, named_index) in [
        (
            "EXPLAIN MATCH (n:Person) USING INDEX n:Person(name) \
             WHERE n.name = 'John' RETURN n",
            "INDEX :Person(name)",
        ),
        (
            "EXPLAIN MATCH (n:Person) USING RANGE INDEX n:Person(name) \
             WHERE n.name = 'John' RETURN n",
            "RANGE INDEX :Person(name)",
        ),
        (
            "EXPLAIN MATCH (n:L1) USING TEXT INDEX n:L1(p1) \
             WHERE n.p1 CONTAINS 'a' RETURN n",
            "TEXT INDEX :L1(p1)",
        ),
        (
            "EXPLAIN MATCH (n:PtC) USING POINT INDEX n:PtC(v) \
             WHERE n.v = point({x: 1.0, y: 2.0}) RETURN n",
            "POINT INDEX :PtC(v)",
        ),
    ] {
        let explained = conn.query(query).unwrap();
        let fired = notifications_of_kind(&explained, NotificationKind::HintedIndexNotFound);
        assert_eq!(fired.len(), 1, "{query}: {:?}", kinds(&explained));
        let notification = fired[0];
        assert_eq!(
            notification.code(),
            "Neo.ClientNotification.Schema.HintedIndexNotFound",
            "{query}"
        );
        assert_eq!(notification.gql_status(), "01N31", "{query}");
        assert_eq!(notification.severity().as_str(), "WARNING", "{query}");
        assert_eq!(notification.category().as_str(), "HINT", "{query}");
        assert_eq!(
            notification.description(),
            format!(
                "warn: hinted index does not exist. Unable to create a plan with \
                 '{named_index}' because the index does not exist."
            ),
            "{query}"
        );
    }
    // Suppress: the index exists and covers the hinted property.
    run(&mut conn, "CREATE INDEX hint_ix FOR (n:Person) ON (n.name)");
    let explained = conn
        .query("EXPLAIN MATCH (n:Person) USING INDEX n:Person(name) WHERE n.name = 'John' RETURN n")
        .unwrap();
    assert!(
        !has_notification(&explained, NotificationKind::HintedIndexNotFound),
        "the existing index serves the hint: {:?}",
        kinds(&explained)
    );
    // Suppress: a composite index covering both hinted properties.
    run(
        &mut conn,
        "CREATE INDEX hint_ix2 FOR (n:Person) ON (n.name, n.surname)",
    );
    let explained = conn
        .query(
            "EXPLAIN MATCH (n:Person) USING INDEX n:Person(name, surname) \
         WHERE n.name = 'John' AND n.surname = 'Smith' RETURN n",
        )
        .unwrap();
    assert!(
        !has_notification(&explained, NotificationKind::HintedIndexNotFound),
        "a covering composite index serves the hint: {:?}",
        kinds(&explained)
    );
    // Fire: the index exists on a different property.
    let explained = conn
        .query("EXPLAIN MATCH (n:Person) USING INDEX n:Person(age) WHERE n.age = 30 RETURN n")
        .unwrap();
    assert_eq!(
        notifications_of_kind(&explained, NotificationKind::HintedIndexNotFound).len(),
        1,
        "{:?}",
        kinds(&explained)
    );
    // Each hint warns on its own (live: one row per unfulfilled hint), on
    // a store with no index at all — the same statement's earlier indexes
    // would serve the Person hint.
    let mut conn = connection();
    let explained = conn
        .query(
            "EXPLAIN MATCH (n:Person), (m:Party), (k:Animal) \
         USING INDEX n:Person(name) \
         USING INDEX m:Party(city) \
         USING INDEX k:Animal(species) \
         WHERE n.name = 'John' AND m.city = 'Reykjavik' AND k.species = 'Sloth' \
         RETURN n",
        )
        .unwrap();
    let fired = notifications_of_kind(&explained, NotificationKind::HintedIndexNotFound);
    assert_eq!(fired.len(), 3, "{:?}", kinds(&explained));
    assert_eq!(
        fired[1].description(),
        "warn: hinted index does not exist. Unable to create a plan with \
         'INDEX :Party(city)' because the index does not exist."
    );
}

/// The join-hint rule: the planner is not cost-based and never plans a
/// hint-directed join, so every `USING JOIN ON` warns 01N30 with the
/// live text naming the hinted keys, one row per hint.
#[test]
fn join_hint_notifications_fire_per_hint() {
    let mut conn = connection();
    // One hint with two keys.
    let explained = conn
        .query(
            "EXPLAIN MATCH (person) \
         WITH person, avg(person.weight) AS weight \
         OPTIONAL MATCH (person)-[]->(friend) \
         USING JOIN ON person, friend \
         RETURN *",
        )
        .unwrap();
    let fired = notifications_of_kind(&explained, NotificationKind::JoinHintUnfulfillable);
    assert_eq!(fired.len(), 1, "{:?}", kinds(&explained));
    let notification = fired[0];
    assert_eq!(
        notification.code(),
        "Neo.ClientNotification.Statement.JoinHintUnfulfillableWarning"
    );
    assert_eq!(notification.gql_status(), "01N30");
    assert_eq!(notification.severity().as_str(), "WARNING");
    assert_eq!(notification.category().as_str(), "HINT");
    assert_eq!(
        notification.description(),
        "warn: join hint unfulfillable. Unable to create a plan with \
         'JOIN ON `person`, `friend`'. Try to change the join key(s) or \
         restructure your query."
    );
    // Two hints, one key each: two rows (live: one per hint).
    let explained = conn
        .query(
            "EXPLAIN MATCH (person) \
         WITH person, avg(person.weight) AS weight \
         OPTIONAL MATCH (person)-[]->(friend) \
         USING JOIN ON person \
         USING JOIN ON friend \
         RETURN *",
        )
        .unwrap();
    let fired = notifications_of_kind(&explained, NotificationKind::JoinHintUnfulfillable);
    assert_eq!(fired.len(), 2, "{:?}", kinds(&explained));
    // The statement-scoped merge sorts by code then description, so the
    // two same-code rows arrive in description order (`friend` < `person`).
    assert_eq!(
        fired[0].description(),
        "warn: join hint unfulfillable. Unable to create a plan with \
         'JOIN ON `friend`'. Try to change the join key(s) or restructure \
         your query."
    );
    assert_eq!(
        fired[1].description(),
        "warn: join hint unfulfillable. Unable to create a plan with \
         'JOIN ON `person`'. Try to change the join key(s) or restructure \
         your query."
    );
}

/// Occurrence scoping (ADR-0363 decision 6): an identical hint written
/// twice is two occurrences, never collapsed into one row — the kind's
/// `occurrence_scoped` row column, not a distant list, is what decides it.
#[test]
fn identical_hints_are_reported_once_per_occurrence() {
    let mut conn = connection();
    let explained = conn
        .query(
            "EXPLAIN MATCH (person) \
         WITH person, avg(person.weight) AS weight \
         OPTIONAL MATCH (person)-[]->(friend) \
         USING JOIN ON person \
         USING JOIN ON person \
         RETURN *",
        )
        .unwrap();
    assert_eq!(
        notifications_of_kind(&explained, NotificationKind::JoinHintUnfulfillable).len(),
        2,
        "two identical hints are two occurrences: {:?}",
        kinds(&explained)
    );
}

/// The index-kind rule, live-verified 2026-11-08: a vector index never
/// serves the hint, so the warning still fires; a text index serves it
/// (live suppresses 01N31 through range, text, point and fulltext
/// indexes alike).
#[test]
fn a_vector_index_does_not_serve_but_a_text_index_does() {
    let mut conn = connection();
    run(
        &mut conn,
        "CREATE VECTOR INDEX hint_vec FOR (n:Person) ON (n.embedding) \
         OPTIONS { indexConfig: { `vector.dimensions`: 3, `vector.similarity_function`: 'cosine' } }",
    );
    let explained = conn
        .query("EXPLAIN MATCH (n:Person) USING INDEX n:Person(embedding) WHERE n.embedding = 1 RETURN n")
        .unwrap();
    assert_eq!(
        notifications_of_kind(&explained, NotificationKind::HintedIndexNotFound).len(),
        1,
        "a vector index cannot serve the hint: {:?}",
        kinds(&explained)
    );
    // A text index serves the hint (live: no 01N31).
    run(
        &mut conn,
        "CREATE TEXT INDEX hint_text FOR (n:Person) ON (n.name)",
    );
    let explained = conn
        .query("EXPLAIN MATCH (n:Person) USING INDEX n:Person(name) WHERE n.name CONTAINS 'x' RETURN n")
        .unwrap();
    assert!(
        !has_notification(&explained, NotificationKind::HintedIndexNotFound),
        "a text index serves the hint: {:?}",
        kinds(&explained)
    );
}

/// The notifications' identifiers render through the canonical display
/// quoting: a name that needs backticks is backticked and a name
/// carrying an embedded backtick escapes it, so an exotic identifier
/// cannot break the message that carries it. Plain names stay bare in
/// the index-hint text and backticked in the join text — byte-identical
/// to the live-pinned spellings the tests above assert.
#[test]
fn hint_notifications_quote_exotic_identifiers() {
    let mut conn = connection();
    // Index hint: the label needs quotes and the hinted property carries
    // an embedded backtick. The hint stays servable (the variable is
    // bound as the labeled node with an equality on the hinted property)
    // so it is the 01N31 description — not a 42N76 rejection — that
    // renders both.
    let explained = conn
        .query(
            "EXPLAIN MATCH (n:`A B`) USING INDEX n:`A B`(`p``1`) \
             WHERE n.`p``1` = 1 RETURN n",
        )
        .unwrap();
    let fired = notifications_of_kind(&explained, NotificationKind::HintedIndexNotFound);
    assert_eq!(fired.len(), 1, "{:?}", kinds(&explained));
    assert_eq!(
        fired[0].description(),
        "warn: hinted index does not exist. Unable to create a plan with \
         'INDEX :`A B`(`p``1`)' because the index does not exist."
    );
    // Join hint: a key carrying an embedded backtick — the
    // always-backticked 01N30 spelling escapes it instead of ending the
    // name early.
    let explained = conn
        .query(
            "EXPLAIN MATCH (`a``b`) \
             WITH `a``b`, avg(`a``b`.weight) AS weight \
             OPTIONAL MATCH (`a``b`)-[]->(friend) \
             USING JOIN ON `a``b`, friend \
             RETURN *",
        )
        .unwrap();
    let fired = notifications_of_kind(&explained, NotificationKind::JoinHintUnfulfillable);
    assert_eq!(fired.len(), 1, "{:?}", kinds(&explained));
    assert!(
        fired[0]
            .description()
            .contains("'JOIN ON `a``b`, `friend`'"),
        "the exotic key renders escaped: {}",
        fired[0].description()
    );
}

/// The TEXT INDEX spelling's end-to-end execution pin, live-verified
/// against 2026.10.1: the hint steers nothing (the planner is not
/// cost-based), but the whole statement rides the engine — the CONTAINS
/// predicate filters the created node's property into the returned row.
#[test]
fn a_text_index_hint_query_returns_its_rows() {
    let mut conn = connection();
    run(&mut conn, "CREATE (:L1 {p1: 'alpha'})");
    assert_eq!(
        scalar_one(
            &mut conn,
            "MATCH (n:L1) USING TEXT INDEX n:L1(p1) WHERE n.p1 CONTAINS 'a' RETURN n.p1 AS p1"
        ),
        string("alpha")
    );
}

/// REL8-3187: `USING POINT INDEX` parses, validates, suppresses `01N31` when
/// a covering point index exists, and returns matching rows end to end
/// across equality, bounding-box, and bounded-distance predicates.
#[test]
fn a_point_index_hint_query_returns_its_rows_and_suppresses_01n31() {
    let mut conn = connection();
    run(
        &mut conn,
        "CREATE (:PtC {id: 1, v: point({x: 1.0, y: 2.0})}), \
                (:PtC {id: 2, v: point({x: 9.0, y: 9.0})}), \
                (:PtC {id: 4, v: point({x: 1.0, y: 2.0})})",
    );
    run(&mut conn, "CREATE POINT INDEX p_PtC FOR (n:PtC) ON (n.v)");
    let eq_query = "MATCH (n:PtC) USING POINT INDEX n:PtC(v) \
                    WHERE n.v = point({x: 1.0, y: 2.0}) \
                    RETURN n.id AS id ORDER BY id";
    let bbox_query = "MATCH (n:PtC) USING POINT INDEX n:PtC(v) \
                      WHERE point.withinBBox(n.v, point({x: 0.0, y: 0.0}), point({x: 2.0, y: 3.0})) \
                      RETURN n.id AS id ORDER BY id";
    let distance_query = "MATCH (n:PtC) USING POINT INDEX n:PtC(v) \
                          WHERE point.distance(n.v, point({x: 1.0, y: 2.0})) < 1.0 \
                          RETURN n.id AS id ORDER BY id";
    let expected = vec![vec![int(1)], vec![int(4)]];
    for query in [eq_query, bbox_query, distance_query] {
        assert_eq!(run(&mut conn, query).rows, expected, "{query}");
    }
    let explained = run(&mut conn, &format!("EXPLAIN {eq_query}"));
    assert!(
        !has_notification(&explained, NotificationKind::HintedIndexNotFound),
        "a covering point index suppresses 01N31: {:?}",
        kinds(&explained)
    );
}

/// REL8-2289: a hint on a property read by `IS NOT NULL` is fulfilled (live
/// 2026.10.1 serves it from a RANGE index) and the query runs end to end;
/// `IS NULL` stays an unfulfillable hint.
#[test]
fn an_index_hint_is_fulfilled_by_is_not_null() {
    let mut conn = connection();
    run(
        &mut conn,
        "CREATE RANGE INDEX user_email FOR (n:User) ON (n.email)",
    );
    run(
        &mut conn,
        "CREATE (:User {email: 'a'}), (:User {email: 'b'}), (:User)",
    );
    assert_eq!(
        scalar_one(
            &mut conn,
            "MATCH (n:User) USING INDEX n:User(email) WHERE n.email IS NOT NULL \
             RETURN count(n)"
        ),
        int(2)
    );
    let statement = "MATCH (n:User) USING INDEX n:User(email) WHERE n.email IS NULL RETURN n";
    let err = common::rows::refused_literal(&mut conn, statement);
    assert!(err.to_string().contains("cannot be fulfilled"), "{err}");
    common::rows::assert_error_class(&err, "SyntaxError", statement);
}

/// A hint on a relationship variable is served by a relationship index on
/// its type, and by nothing else: a node index on a same-named label does
/// not suppress `01N31`, and a relationship index does not serve a node
/// hint.
#[test]
fn a_relationship_hint_is_served_by_a_relationship_index_only() {
    let hinted = "EXPLAIN MATCH ()-[r:REL]->() USING INDEX r:REL(age) WHERE r.age > 1 RETURN r";
    let node_hinted = "EXPLAIN MATCH (n:REL) USING INDEX n:REL(age) WHERE n.age > 1 RETURN n";
    let fires = |conn: &mut relate::Connection, query: &str| {
        let explained = conn.query(query).unwrap();
        has_notification(&explained, NotificationKind::HintedIndexNotFound)
    };

    let mut conn = connection();
    run(&mut conn, "CREATE INDEX FOR (n:REL) ON (n.age)");
    assert!(
        fires(&mut conn, hinted),
        "a node index must not serve a relationship hint"
    );

    let mut conn = connection();
    run(&mut conn, "CREATE INDEX FOR ()-[r:REL]-() ON (r.age)");
    assert!(
        !fires(&mut conn, hinted),
        "a relationship index serves the relationship hint"
    );
    assert!(
        fires(&mut conn, node_hinted),
        "a relationship index must not serve a node hint"
    );
}

/// An inline property map is the equality an index hint needs: the hinted
/// query runs, with one hint per pattern node, and returns the matched rows
/// (the form the LOAD CSV hint scenarios use; `WHERE` and inline forms are
/// the same predicate).
#[test]
fn an_inline_property_map_fulfils_an_index_hint() {
    let mut conn = connection();
    run(
        &mut conn,
        "UNWIND range(0, 9) AS i CREATE (:Login {loginId: toString(i)}), \
         (:Permission {platformId: toString(i)})",
    );
    run(&mut conn, "CREATE INDEX FOR (l:Login) ON (l.loginId)");
    run(
        &mut conn,
        "CREATE INDEX FOR (p:Permission) ON (p.platformId)",
    );
    let both = "UNWIND [{u: '1', p: '5'}, {u: '2', p: '4'}] AS line \
                MATCH (l:Login {loginId: line.u}), (p:Permission {platformId: line.p}) \
                USING INDEX l:Login(loginId) USING INDEX p:Permission(platformId) \
                RETURN count(*) AS n";
    assert_eq!(scalar_one(&mut conn, both), int(2));
    // The inline map on a different property does not serve the hint.
    let err = conn
        .query("MATCH (l:Login {other: 1}) USING INDEX l:Login(loginId) RETURN l")
        .unwrap_err();
    assert!(err.to_string().contains("cannot be fulfilled"), "{err}");
}
