//! REL8-2700 / ADR-0850: repeated MATCH/DELETE/CREATE of one node's
//! single relationship stays correct end to end — every run relinks every
//! cycle and the read the loop's MATCH runs still answers after the deletes
//! (AoC finding 3.2: four consecutive 2,000-cycle runs grew 0.07 → 0.16 →
//! 0.26 → 0.36 s).
//!
//! The cost-stability invariant is pinned as work kept, not time taken: the
//! commit reclaims the deletes no pinned snapshot can still see, so the
//! adjacency holds one hop after every commit
//! (`graph/tests/reclaim.rs::rel8_2700_repeated_relink_commits_keep_the_adjacency_flat`).
//! A wall-clock ratio over ~40 ms runs is host-borderline — scheduler noise
//! alone moves it past a generous bound under load — so none is asserted here.

use crate::common;

#[test]
fn rel8_2700_relink_delete_loop_relinks_and_reads_every_cycle() {
    let mut conn = common::fixtures::connection();
    conn.query("CREATE (k:K)-[:AT]->(:P)").unwrap();

    // Four successive statements: each relinks over the deletes the earlier
    // ones committed (the AoC loop's shape), and each must still relink
    // every cycle — stated, not assumed.
    for run in 0..4 {
        let relinked = common::rows::column_ints(
            &mut conn,
            "UNWIND range(1, 2000) AS i CALL (i) { \
               MATCH (k:K)-[r:AT]->(p) DELETE r CREATE (k)-[:AT]->(p) \
             } RETURN count(*)",
        );
        assert_eq!(relinked, vec![2000], "run {run} relinked every cycle");
    }
    // The read the loop's MATCH runs answers after the deletes (the
    // report's probe shape): one relationship, read 2,000 times.
    let read = common::rows::column_ints(
        &mut conn,
        "UNWIND range(1, 2000) AS i CALL (i) { \
           MATCH (k:K)-[r:AT]->(p) RETURN p \
         } RETURN count(*)",
    );
    assert_eq!(read, vec![2000]);
    let links = common::rows::column_ints(&mut conn, "MATCH (:K)-[r:AT]->(:P) RETURN count(r)");
    assert_eq!(links, vec![1], "exactly one live relationship remains");
}
