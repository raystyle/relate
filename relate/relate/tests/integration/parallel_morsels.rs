//! End-to-end integration tests for Wave 6A parallel morsel-driven execution:
//! differential parity, tight memory-pool graceful fallback, uncommitted write
//! isolation, and cooperative cancellation.

use std::collections::BTreeMap;

use relate::{CancelToken, Database, Error, OpenOptions, Value};
use relate_core::with_query_threads;

fn seed_db(db: &Database) {
    let mut conn = db.connect().unwrap();
    conn.query("UNWIND range(0, 3) AS i CREATE (:Tag {id: i})")
        .unwrap();
    conn.query("UNWIND range(0, 15) AS i CREATE (:Person {id: i})")
        .unwrap();
    conn.query("UNWIND range(0, 1) AS i CREATE (:City {id: i})")
        .unwrap();
    conn.query("MATCH (p:Person), (c:City) WHERE p.id % 2 = c.id CREATE (p)-[:LOCATED_IN]->(c)")
        .unwrap();
    // 16 :Person nodes x 12 :PEER edges each (192 edges total) so 3-hop
    // chains starting at 4,400 :Post hubs exceed MIN_PARALLEL_WORK_UNITS
    // (50,000) while seeding in < 1 ms and fitting in a tight workspace pool.
    conn.query(
        "MATCH (a:Person), (b:Person) \
         WHERE ((b.id - a.id + 16) % 16) >= 1 AND ((b.id - a.id + 16) % 16) <= 12 \
         CREATE (a)-[:PEER]->(b)",
    )
    .unwrap();
    // 4,400 hubs with overlapping :Post:Comment labels, seeded in small
    // batches so even a tight workspace pool seeds cleanly.
    for batch in 0..10 {
        let start = batch * 440;
        let end = start + 439;
        conn.query(&format!(
            "UNWIND range({start}, {end}) AS i \
             CREATE (m:Post {{id: i, score: i % 10}}) \
             WITH m, i WHERE i % 3 = 0 SET m:Comment"
        ))
        .unwrap();
        conn.query(&format!(
            "MATCH (m:Post), (t:Tag) \
             WHERE m.id >= {start} AND m.id <= {end} AND m.id % 4 = t.id \
             CREATE (m)-[:HAS_TAG]->(t)"
        ))
        .unwrap();
        conn.query(&format!(
            "MATCH (m:Post), (p:Person) \
             WHERE m.id >= {start} AND m.id <= {end} AND m.id % 16 = p.id \
             CREATE (m)-[:HAS_CREATOR]->(p)"
        ))
        .unwrap();
    }
    // 320 :Actor nodes (5 chunks of 64 lanes) for MS-BFS distinct fold
    conn.query("UNWIND range(0, 319) AS i CREATE (:Actor {id: i})")
        .unwrap();
    conn.query("MATCH (a:Actor), (b:Actor) WHERE (a.id + 1) % 320 = b.id CREATE (a)-[:KNOWS]->(b)")
        .unwrap();
}

#[test]
fn parallel_morsels_end_to_end_parity_and_tight_pool_fallback() {
    // Tight workspace pool (512 KiB): enough to seed the fixture and run
    // serially, while forcing worker-count shrinking / serial fallback when
    // parallel workers would exceed the pool.
    let opts = OpenOptions {
        concurrent_logical_workspace_limit: Some(512 * 1024),
        ..OpenOptions::default()
    };
    let db = Database::open_with(":memory:", opts).unwrap();
    seed_db(&db);
    let mut conn = db.connect().unwrap();

    let queries = [
        // High-volume 3-hop chain (est_work_units > 100k -> engages parallel workers on threads=4)
        "MATCH (m:Post)-[:HAS_CREATOR]->(p:Person)-[:PEER]->(p2:Person)-[:LOCATED_IN]->(c:City) RETURN count(*)",
        "MATCH (m:Post|Comment)-[:HAS_CREATOR]->(p:Person)-[:PEER]->(p2:Person)-[:LOCATED_IN]->(c:City) RETURN count(*)",
        "MATCH (m)-[:HAS_CREATOR]->(p:Person)-[:LOCATED_IN]->(c:City) RETURN count(*)",
        "MATCH (m:Post|Comment)-[:HAS_CREATOR]->(p:Person)-[:LOCATED_IN]->(c:City) RETURN count(*)",
        "MATCH (t:Tag)<-[:HAS_TAG]-(m:Post)-[:HAS_CREATOR]->(p:Person)-[:LOCATED_IN]->(c:City) RETURN count(*)",
        "MATCH (t:Tag)<-[:HAS_TAG]-(m:Post|Comment)-[:HAS_CREATOR]->(p:Person) RETURN count(*)",
        "MATCH (a:Actor)-[:KNOWS*1..2]->(b:Actor) RETURN count(DISTINCT a), count(DISTINCT b)",
    ];

    for q in queries {
        let serial = with_query_threads(1, || conn.query(q).unwrap());
        let parallel = with_query_threads(4, || conn.query(q).unwrap());
        assert_eq!(
            serial.rows, parallel.rows,
            "tight-pool threads=1 vs threads=4 mismatch for: {q}"
        );
    }
}

#[test]
fn parallel_morsels_uncommitted_tx_and_cancellation() {
    let db = Database::open(":memory:").unwrap();
    seed_db(&db);
    let mut conn = db.connect().unwrap();

    let chain_q =
        "MATCH (m:Post|Comment)-[:HAS_CREATOR]->(p:Person)-[:PEER]->(p2:Person)-[:LOCATED_IN]->(c:City) RETURN count(*)";
    let base = with_query_threads(4, || conn.query(chain_q).unwrap());
    let Value::Int(base_count) = base.rows[0][0] else {
        panic!("expected int");
    };

    // Uncommitted explicit transaction must stay serial and observe own writes.
    conn.begin().unwrap();
    conn.query(
        "MATCH (t:Tag {id: 0}), (p:Person {id: 0}) \
         CREATE (m:Post {id: 999999})-[:HAS_TAG]->(t), (m)-[:HAS_CREATOR]->(p)",
    )
    .unwrap();
    let in_tx = with_query_threads(4, || conn.query(chain_q).unwrap());
    let Value::Int(tx_count) = in_tx.rows[0][0] else {
        panic!("expected int");
    };
    assert_eq!(tx_count, base_count + 12);
    conn.rollback().unwrap();

    // Pre-cancelled token must return Error::Cancelled cleanly under threads=4.
    let token = CancelToken::new();
    token.cancel();
    let err = with_query_threads(4, || {
        conn.query_with_params_cancellable(chain_q, BTreeMap::new(), token)
    })
    .expect_err("cancelled query must return Error::Cancelled");
    assert!(matches!(err, Error::Cancelled), "unexpected error: {err:?}");
}
