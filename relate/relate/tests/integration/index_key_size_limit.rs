//! ADR-0764: a property value whose range-index key exceeds Neo4j's
//! 8175-byte cap fails the write boundary — the parity finding's repros
//! (a string over about 8 kB on an indexed property) against the store's
//! real schema surfaces: a range index, a uniqueness constraint's backing
//! index, a text index and a relationship index, with the boundary pair
//! and the non-indexed control on each side.

use crate::common;

use common::fixtures::chars;
use common::rows::{run, scalar_one};
use relate::Value;

/// The schema the repros run against: the indexed-variant shape of the
/// finding's seed graph, reduced to the properties these tests write.
fn schema(conn: &mut relate::Connection) {
    run(conn, "CREATE RANGE INDEX idx_g_name FOR (n:G) ON (n.name)");
    run(conn, "CREATE TEXT INDEX txt_g_name FOR (n:G) ON (n.name)");
    run(
        conn,
        "CREATE CONSTRAINT uq_p_name FOR (n:P) REQUIRE n.name IS UNIQUE",
    );
    run(
        conn,
        "CREATE RANGE INDEX idx_r_role FOR ()-[r:R]-() ON (r.role)",
    );
}

/// The one refusal assertion: the message text and the binding class the
/// nested `ArgumentError` token reports — one execution, both facets.
fn assert_refused(conn: &mut relate::Connection, statement: &str, size: usize, index: &str) {
    let error = common::rows::refused_literal(conn, statement);
    assert_eq!(
        error.to_string(),
        format!(
            "ArgumentError: The property value size: {size} is too large for the index: \
             `{index}` you are trying to add it to. See the Operations Manual \
             for index limitations"
        ),
        "{statement}"
    );
    common::rows::assert_error_class(&error, "ArgumentError", statement);
}

/// The finding's two repros: a 10000-character string on a property a
/// range index covers fails, naming the index (the constraint's backing
/// index for `:P`, the plain range index for `:G`); the statement writes
/// nothing.
#[test]
fn a_string_over_the_cap_fails_on_each_index_kind() {
    let mut conn = common::fixtures::connection();
    schema(&mut conn);
    let person = format!("CREATE (:P {{name: {}}})", chars(10_000));
    assert_refused(&mut conn, &person, 10_011, "uq_p_name");
    let genre = format!("CREATE (:G {{name: {}}})", chars(10_000));
    assert_refused(&mut conn, &genre, 10_011, "idx_g_name");
    let role = format!("CREATE (:A)-[:R {{role: {}}}]->(:B)", chars(10_000));
    assert_refused(&mut conn, &role, 10_011, "idx_r_role");
    assert_eq!(
        scalar_one(&mut conn, "MATCH (n) RETURN count(n)"),
        Value::Int(0)
    );
}

/// The controls the finding records as agreeing: a string under the cap
/// on an indexed property, and the same over-cap string on a property no
/// index covers, both commit. A property under a TEXT index alone carries
/// no range cap at all.
#[test]
fn the_finding_controls_keep_committing() {
    let mut conn = common::fixtures::connection();
    schema(&mut conn);
    run(
        &mut conn,
        &format!("CREATE (:G {{name: {}}})", chars(3_000)),
    );
    run(
        &mut conn,
        &format!("CREATE (:G {{name: 'a', bio: {}}})", chars(10_000)),
    );
    assert_eq!(
        scalar_one(&mut conn, "MATCH (n:G) RETURN count(n)"),
        Value::Int(2)
    );
}

/// The exact boundary: 8164 UTF-8 bytes are the 8175-byte cap exactly,
/// 8165 crosses it.
#[test]
fn the_boundary_pair_pins_the_cap() {
    let mut conn = common::fixtures::connection();
    schema(&mut conn);
    run(&mut conn, &format!("CREATE (:G {{name: {}}})", chars(8164)));
    let over = format!("CREATE (:G {{name: {}}})", chars(8165));
    assert_refused(&mut conn, &over, 8176, "idx_g_name");
}

/// A `CALL { … } IN TRANSACTIONS` batch closes the same write boundary
/// per batch (the statement scope), so a batch writing an
/// over-cap value fails inside the statement and nothing commits.
#[test]
fn an_in_transactions_batch_closes_the_boundary_per_batch() {
    let mut conn = common::fixtures::connection();
    schema(&mut conn);
    let statement = format!(
        "UNWIND range(1, 3) AS i CALL {{ WITH i CREATE (:G {{name: {}}}) }} IN TRANSACTIONS",
        chars(10_000)
    );
    assert_refused(&mut conn, &statement, 10_011, "idx_g_name");
    assert_eq!(
        scalar_one(&mut conn, "MATCH (n:G) RETURN count(n)"),
        Value::Int(0)
    );
}
