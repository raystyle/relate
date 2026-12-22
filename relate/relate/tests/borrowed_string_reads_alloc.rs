//! String reads run on borrowed record data: the allocations of a
//! statement that tests, slices or groups by a stored string follow the
//! number of distinct answers, never the number of rows. Each statement
//! runs over two graphs, 4,000 and 16,000 users, whose strings are plain
//! text and civil timestamp packs; the allocation-count rise per extra row
//! must stay far below one. A path that decodes a row's string into an
//! owned value allocates at least once per row and fails by an order of
//! magnitude. The one test of this binary owns the process's allocator
//! counters.

use relate::Database;
use relate_test_support::counting_alloc::{allocs, reset_counts, Counting};

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The allocations one run of `statement` makes, after a warm-up run has
/// planned it.
fn allocations_of(conn: &mut relate::Connection, statement: &str) -> u64 {
    conn.query(statement).unwrap();
    reset_counts();
    let result = conn.query(statement).unwrap();
    let made = allocs();
    assert!(!result.rows.is_empty(), "{statement}: answers");
    made
}

/// A connection over `users` users, registrations and regions cycling
/// through a few values.
fn sized_graph(users: usize) -> (Database, relate::Connection) {
    let db = Database::open(":memory:").unwrap();
    let mut conn = db.connect().unwrap();
    conn.query(&format!(
        "UNWIND range(1, {users}) AS i CREATE (:User {{
            registration: '201' + toString(i % 4) + '-04-03 12:11:0' + toString(i % 10),
            region: CASE i % 3 WHEN 0 THEN 'zilina' WHEN 1 THEN 'bratislava' ELSE 'kosice' END
        }})"
    ))
    .unwrap();
    (db, conn)
}

/// Allocations an extra row may cost.
const BUDGET_PER_ROW: f64 = 0.25;

#[test]
fn string_reads_allocate_per_answer_not_per_row() {
    const SMALL: usize = 4_000;
    const LARGE: usize = 16_000;
    let (_small_db, mut small_graph) = sized_graph(SMALL);
    let (_large_db, mut large_graph) = sized_graph(LARGE);
    for statement in [
        "MATCH (u:User) RETURN substring(u.registration, 0, 4) AS y, count(*) AS c",
        "MATCH (u:User) RETURN u.region AS r, count(*) AS c",
        "MATCH (u:User) WHERE u.region = 'bratislava' RETURN count(*) AS c",
        "MATCH (u:User) WHERE u.registration = '2011-04-03 12:11:01' RETURN count(*) AS c",
        "MATCH (u:User {region: 'kosice'}) RETURN count(*) AS c",
        "MATCH (u:User) WHERE u.region STARTS WITH 'bra' RETURN count(*) AS c",
        "MATCH (u:User) WHERE u.registration STARTS WITH '2011-04' RETURN count(*) AS c",
        "MATCH (u:User) RETURN substring(u.region, 0, 3) AS p, count(*) AS c",
    ] {
        let small = allocations_of(&mut small_graph, statement);
        let large = allocations_of(&mut large_graph, statement);
        let per_row = (large as f64 - small as f64) / (LARGE - SMALL) as f64;
        assert!(
            per_row < BUDGET_PER_ROW,
            "`{statement}` allocated {per_row:.2} per extra row ({small} at {SMALL}, \
             {large} at {LARGE}); a string read must not build an owned string per row"
        );
    }
}
