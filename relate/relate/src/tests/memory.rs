use std::time::Duration;

use crate::{Database, Error, OpenOptions, Value};

use super::support::{invalid_id_shapes, node};

/// An in-memory database opened under a logical graph size limit — the one
/// spelling of the reserved-limit policy these tests share. The
/// `checkpoint_interval` case below keeps its own options.
fn open_limited(limit: u64) -> Database {
    Database::open_with(
        ":memory:",
        OpenOptions {
            logical_graph_size_limit: Some(limit),
            ..OpenOptions::default()
        },
    )
    .unwrap()
}

#[test]
fn range_index_moves_memory_usage() {
    let plain = {
        let db = Database::open(":memory:").unwrap();
        let mut c = db.connect().unwrap();
        c.query("CREATE (:Flat {id: 1})").unwrap();
        db.memory_usage().unwrap().0
    };
    let indexed = {
        let db = Database::open(":memory:").unwrap();
        let mut c = db.connect().unwrap();
        c.query("CREATE RANGE INDEX Flat_id FOR (n:Flat) ON (n.id)")
            .unwrap();
        c.query("CREATE (:Flat {id: 1})").unwrap();
        db.memory_usage().unwrap().0
    };
    assert!(
        indexed > plain,
        "plain={plain} indexed={indexed} delta={}",
        indexed as i64 - plain as i64
    );
}

#[test]
fn logical_graph_size_limit_rejects_growing_writes_reads_ok() {
    let db = open_limited(1);
    let mut c = db.connect().unwrap();
    let err = c.query("CREATE (n:Person {name: 'Ada'})").unwrap_err();
    assert!(
        matches!(
            err,
            Error::Capacity {
                used: 434,
                limit: 1,
                ..
            }
        ),
        "{err}"
    );
    let r = c.query("RETURN 1 AS n").unwrap();
    assert_eq!(r.rows[0][0], Value::Int(1));
    let (used, limit) = db.memory_usage().unwrap();
    // Two namespace graphs (ADR-0229 dropped the `system_ontologies`
    // slot), each interning "*" and "" plus the label-set table's
    // pre-seeded empty set (ADR-0900 decision 7).
    assert_eq!(used, 434);
    assert_eq!(limit, Some(1));
}

/// ADR-0817: a refusal on a near-empty store names the refused write, so
/// `used` well under `limit` no longer reads as spare room.
#[test]
fn logical_graph_size_limit_refusal_names_the_requested_bytes_and_the_flag() {
    let db = open_limited(20_000);
    let mut c = db.connect().unwrap();
    let err = c
        .query("UNWIND range(1, 200) AS i CREATE (:N {i: i}) RETURN count(*) AS c")
        .unwrap_err();
    let Error::Capacity {
        used,
        limit,
        kind: crate::CapacityKind::Graph { requested },
    } = err
    else {
        panic!("expected the graph capacity refusal: {err}");
    };
    assert_eq!(limit, 20_000);
    assert!(used < limit, "used is the pre-write charge: {used}");
    assert!(
        used + requested > limit,
        "the refused write is what crosses the cap: used={used} requested={requested}"
    );
    let text = err.to_string();
    assert!(
        text.starts_with(&format!(
            "capacity exceeded: used={used} limit={limit} requested={requested}"
        )) && text.contains("--logical-graph-size-limit"),
        "{text}"
    );
}

/// Fill until the cap, delete every node, then create one more. `index` is
/// run first when set, so the fill charges the indexed path. `expected_nodes`
/// is how many creates succeed before `Error::Capacity`; a change in the
/// per-node account moves this count.
fn logical_graph_size_limit_delete_then_create_recovers_with(
    limit_bytes: u64,
    index: Option<&str>,
    expected_nodes: u32,
) {
    let db = open_limited(limit_bytes);
    let mut c = db.connect().unwrap();
    if let Some(index) = index {
        c.query(index).unwrap();
    }
    let mut created = 0u32;
    loop {
        match c.query("CREATE (n:Person {name: 'xxxxxxxx'})") {
            Ok(_) => created += 1,
            Err(Error::Capacity { used, limit, .. }) => {
                assert!(used <= limit, "used={used} limit={limit}");
                break;
            }
            Err(e) => panic!("{e}"),
        }
        assert!(created < 400, "should hit the cap");
    }
    assert_eq!(created, expected_nodes, "used bytes per node changed");
    c.query("MATCH (n:Person) RETURN count(n) AS n").unwrap();
    c.query("MATCH (n:Person) DETACH DELETE n").unwrap();
    // Tombstones stay in the floor until checkpoint GC.
    let held = c.query("CREATE (n:Person {name: 'xxxxxxxx'})");
    assert!(
        matches!(held, Err(Error::Capacity { .. })),
        "delete must not free the floor before GC: {held:?}"
    );
    db.checkpoint().unwrap();
    c.query("CREATE (n:Person {name: 'ok'})").unwrap();
    let (used, limit) = db.memory_usage().unwrap();
    assert_eq!(limit, Some(limit_bytes));
    assert!(used > 0 && used <= limit_bytes, "used={used}");
}

#[test]
fn logical_graph_size_limit_delete_then_create_recovers() {
    // Thirty-two unindexed string nodes fit in 5_000; the thirty-third does
    // not (seventeen when each node's property vectors were charged beside
    // the version: a packed record, ADR-0909, charges only its few bytes).
    // The shared :Person label vector is counted once. A
    // never-updated node is an inline slot in the id array (ADR-0529,
    // ADR-0532), and the array's ladder reservation (ADR-0617) holds the
    // nodes on its rungs.
    logical_graph_size_limit_delete_then_create_recovers_with(5_000, None, 32);
}

#[test]
fn logical_graph_size_limit_delete_then_create_recovers_text_index() {
    // Width-3 postings on `xxxxxxxx` (6 trigrams): 196 fit in 50_000, the
    // 197th does not — the 32-byte `Value` (ADR-0904) shrinks the per-node
    // property slot, so the count rose from 158, and the label-set table's
    // pre-seeded empty set (ADR-0900 decision 7) shifted it by one. The
    // first :Person create charges its LABEL_COUNT_ENTRY_BYTES entry. Past
    // 128 nodes the id array's ladder reservation (ADR-0617) holds 139
    // slots, and that smaller spare — the old doubling held 256 — is why
    // the count rose from the old 140. Storing a node's labels as a 4-byte
    // set id (ADR-0900 decisions 7-9) then removed the 24-byte label-`Vec`
    // header from the node slot and the label-id heap from the record
    // account, so the same ceiling holds 26 more nodes; the set's own ids
    // are charged once, in the interner, not per node. Packed property
    // records (ADR-0909) then drop the per-node vector heap, so the count
    // is re-measured.
    logical_graph_size_limit_delete_then_create_recovers_with(
        50_000,
        Some("CREATE TEXT INDEX person_name FOR (n:Person) ON (n.name)"),
        276,
    );
}

#[test]
fn logical_graph_size_limit_concurrent_reserve() {
    use std::sync::{Arc, Barrier};
    let probe = Database::open(":memory:").unwrap();
    let mut c = probe.connect().unwrap();
    c.query("CREATE (n:T {s: 'abcdefghijklmnopqrstuvwxyz0123456789'})")
        .unwrap();
    let (one, _) = probe.memory_usage().unwrap();
    // The first node of a label set also creates the count entries (the
    // label's and the label set's); the marginal cost the limit's slack
    // halves is a second node of the same set, which creates none.
    c.query("CREATE (n:T {s: 'abcdefghijklmnopqrstuvwxyz0123456789'})")
        .unwrap();
    let (two, _) = probe.memory_usage().unwrap();
    drop(c);
    drop(probe);
    // Room for the resident node plus half of another.
    let marginal = two - one;
    let limit = one + marginal / 2;
    let db = Arc::new(open_limited(limit));
    let barrier = Arc::new(Barrier::new(2));
    let mut hs = Vec::new();
    for _ in 0..2 {
        let db = Arc::clone(&db);
        let barrier = Arc::clone(&barrier);
        hs.push(std::thread::spawn(move || {
            barrier.wait();
            let mut c = db.connect().unwrap();
            c.query("CREATE (n:T {s: 'abcdefghijklmnopqrstuvwxyz0123456789'})")
        }));
    }
    let results: Vec<_> = hs.into_iter().map(|h| h.join().unwrap()).collect();
    let oks = results.iter().filter(|r| r.is_ok()).count();
    let caps = results
        .iter()
        .filter(|r| matches!(r, Err(Error::Capacity { .. })))
        .count();
    assert_eq!(oks, 1, "exactly one commit: {results:?}");
    assert_eq!(caps, 1, "the other is Capacity: {results:?}");
}

#[test]
fn logical_graph_size_limit_open_over_limit_replay_then_reject() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_str().unwrap();
    {
        let db = Database::open(path).unwrap();
        let mut c = db.connect().unwrap();
        c.query("CREATE (n:Person {name: 'Ada'})").unwrap();
    }
    let db = Database::open_with(
        path,
        OpenOptions {
            checkpoint_interval: Some(Duration::ZERO),
            logical_graph_size_limit: Some(1),
            ..OpenOptions::default()
        },
    )
    .unwrap();
    let mut c = db.connect().unwrap();
    let r = c.query("MATCH (n:Person) RETURN n.name AS name").unwrap();
    assert_eq!(r.rows[0][0].as_string(), Some("Ada"));
    let (used, limit) = db.memory_usage().unwrap();
    assert!(used > 1, "replayed snapshot used={used}");
    assert_eq!(limit, Some(1));
    let err = c.query("CREATE (n:Person {name: 'Bob'})").unwrap_err();
    assert!(matches!(err, Error::Capacity { limit: 1, .. }), "{err}");
}

#[test]
fn logical_graph_size_limit_zero_is_unlimited() {
    let db = open_limited(0);
    let mut c = db.connect().unwrap();
    c.query("CREATE (n:Person {name: 'Ada'})").unwrap();
    let (used, limit) = db.memory_usage().unwrap();
    assert!(used > 0);
    assert_eq!(limit, None);
}

/// LABS-370 (security follow-up): the commit admission estimate includes
/// the count family's stats-map entry growth — one rel between two
/// multi-label nodes materializes labels(start) × labels(end) pair entries,
/// and that growth is charged BEFORE the commit applies, so the write is
/// rejected with `Capacity` at admission instead of landing past the cap.
#[test]
fn logical_graph_size_limit_rejects_stats_entry_growth_pre_commit() {
    // Measure the fill phase under a generous cap: two 8-label nodes.
    let fill = "CREATE (a:X1:X2:X3:X4:X5:X6:X7:X8), (b:Y1:Y2:Y3:Y4:Y5:Y6:Y7:Y8)";
    let probe = open_limited(u64::MAX / 4);
    let mut c = probe.connect().unwrap();
    c.query(fill).unwrap();
    let (used, limit) = probe.memory_usage().unwrap();
    assert_eq!(limit, Some(u64::MAX / 4));

    // Reopen with the cap set between the fill and the rel: the rel's own
    // bytes fit the headroom, its 8×8 pair-entry (plus 8 histogram-entry)
    // growth does not — pre-commit admission rejects it.
    let db = open_limited(used + 4_000);
    let mut c = db.connect().unwrap();
    c.query(fill).unwrap();
    let rel = "MATCH (a:X1) MATCH (b:Y1) CREATE (a)-[:R]->(b)";
    let rejected = c.query(rel);
    assert!(
        matches!(rejected, Err(Error::Capacity { .. })),
        "the stats entry growth must reject the rel at admission: {rejected:?}"
    );
    // The cap is not merely exhausted: a small write still fits.
    c.query("CREATE (z:Z1)").unwrap();
    // And under a headroom that covers the growth, the same rel lands.
    let db = open_limited(used + 40_000);
    let mut c = db.connect().unwrap();
    c.query(fill).unwrap();
    c.query(rel).unwrap();
}

/// Out-of-range ids in a replicated batch are refused with a storage error
/// once a size limit is configured. Without the limit the commit's own id
/// validation refuses them before anything prices the batch; with it, the
/// admission estimate reads the ids *first* and must price nothing rather
/// than refuse (or panic) there. The limit-free refusal is
/// `persisted_sentinel::invalid_replicated_ids_leave_existing_wal_and_graph_reopenable`.
#[test]
fn invalid_replicated_ids_are_refused_under_a_size_limit() {
    for (name, invalid) in invalid_id_shapes() {
        let db = open_limited(1 << 20);
        let err = db.apply_replicated(1, vec![node(0), invalid]).unwrap_err();
        assert!(matches!(err, Error::Storage(_)), "{name}: {err}");
    }
}

/// ADR-0908 / ADR-0909: a store restored from a checkpoint is charged what it
/// holds. Node property heap is the packed record's exact length however the
/// store was built, so the restored figure equals the live-built one (it once
/// read below it, by the reserved-ladder slack), and a ceiling with room for
/// exactly one more node admits that write after the restore.
#[test]
fn a_restored_store_is_admitted_at_its_real_footprint_under_a_ceiling() {
    const NODES: usize = 12;
    let create = "CREATE (:N {a: 1, b: 2, c: 3, d: 4, e: 5, f: 6, g: 7, h: 8, i: 9})";
    // The same nine properties set one by one: a packed record is exactly
    // sized however it was built (ADR-0909), so both seeds charge the same.
    let grown = "CREATE (n:N) SET n.a = 1, n.b = 2, n.c = 3, n.d = 4, n.e = 5, \
                 n.f = 6, n.g = 7, n.h = 8, n.i = 9";
    let seed = |path: &str, statement: &str| {
        let db = Database::open(path).unwrap();
        let mut c = db.connect().unwrap();
        for _ in 0..NODES {
            c.query(statement).unwrap();
        }
        db
    };
    let reopen = |path: &str, limit: Option<u64>| {
        Database::open_with(
            path,
            OpenOptions {
                logical_graph_size_limit: limit,
                ..OpenOptions::default()
            },
        )
        .unwrap()
    };

    // Built live: measured through the same session.
    let live_used = {
        let dir = tempfile::tempdir().unwrap();
        let db = seed(dir.path().to_str().unwrap(), grown);
        db.memory_usage().unwrap().0
    };
    // Restored from a checkpoint.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_str().unwrap();
    seed(path, create).checkpoint().unwrap();
    let restored_used = reopen(path, None).memory_usage().unwrap().0;
    // Was `restored_used < live_used` (the Vec ladder's slack, ADR-0908).
    assert_eq!(restored_used, live_used);

    // What one more node costs, measured on an unlimited reopen of a copy
    // (the write persists, so it must not touch the store under test).
    let node_cost = {
        let copy = tempfile::tempdir().unwrap();
        let copy_path = copy.path().to_str().unwrap();
        seed(copy_path, create).checkpoint().unwrap();
        let db = reopen(copy_path, None);
        let before = db.memory_usage().unwrap().0;
        db.connect().unwrap().query(create).unwrap();
        db.memory_usage().unwrap().0 - before
    };
    // A ceiling with room for exactly that node admits it.
    let limit = restored_used + node_cost;
    let db = reopen(path, Some(limit));
    let before = db.memory_usage().unwrap().0;
    assert_eq!(before, restored_used);
    let mut c = db.connect().unwrap();
    c.query(create).expect("admitted at the restored footprint");
    let after = db.memory_usage().unwrap().0;
    assert!(after <= limit, "the admitted write stays under the ceiling");
}
