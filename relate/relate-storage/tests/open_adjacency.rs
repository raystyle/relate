//! A store opened from a checkpoint plus a WAL tail has the adjacency of
//! the graph that wrote it: the checkpoint load builds adjacency once and
//! the replayed tail keeps it current. Checked for the root-layout
//! snapshot codecs (Parquet, JSON) through the read-write open and the
//! read-only open a follower reloads through — the markdown codec is
//! excluded below for its own id-assignment reason.

use std::collections::BTreeMap;

use relate_core::{NodeId, RelId, Value};
use relate_executor::{Graph, RedoOp, Side};
use relate_storage::{
    checkpoint_with_lsn, memory_store_with_codec, open_store, open_store_readonly,
    SnapshotCodecKind, Wal,
};

fn create_node(id: NodeId) -> RedoOp {
    RedoOp::create_node(id, vec!["N".into()], BTreeMap::new())
}

fn create_rel(id: RelId, start: NodeId, end: NodeId, rel_type: &str) -> RedoOp {
    RedoOp::create_rel(id, start, end, rel_type.into(), BTreeMap::new())
}

/// Log `ops` and apply them to `writer`, as a database commit does.
fn commit(writer: &Graph, wal: &mut Wal, ops: Vec<RedoOp>) {
    let ts = writer.commit_ts() + 1;
    wal.append_commit(ts, &ops).unwrap();
    writer.apply_redo(ops, ts).unwrap();
}

/// Each live node's outgoing and incoming hops, as stored and as an
/// expansion at the commit timestamp sees them.
fn adjacency(g: &Graph) -> Vec<(NodeId, [Vec<RelId>; 4])> {
    let ts = g.commit_ts();
    let visible = |hops: &[RelId]| -> Vec<RelId> {
        hops.iter()
            .copied()
            .filter(|id| g.rel_at(*id, ts).is_some())
            .collect()
    };
    g.all_node_ids_at(ts)
        .into_iter()
        .map(|id| {
            let (out, inc) = (g.degree_out(id), g.degree_in(id));
            (id, [visible(&out), visible(&inc), out, inc])
        })
        .collect()
}

/// The live nodes whose stored outgoing hops, and whose stored incoming
/// hops, list relationship `rel`, a node once per listing.
fn hop_holders(g: &Graph, rel: RelId) -> [Vec<NodeId>; 2] {
    let nodes = g.all_node_ids_at(g.commit_ts());
    let held = |hops: fn(&Graph, NodeId) -> Vec<RelId>| {
        let mut held = Vec::new();
        for &node in &nodes {
            held.extend(
                hops(g, node)
                    .into_iter()
                    .filter(|r| *r == rel)
                    .map(|_| node),
            );
        }
        held
    };
    [held(Graph::degree_out), held(Graph::degree_in)]
}

// The codecs these suites drive are the snapshot containers: their
// checkpoint reload preserves the writer's raw node/rel ids — the property
// the adjacency tests need. A folder-store codec assigns node ids in its
// own file order (the markdown vault's vault-path order, ADR-0406 §2), so
// its WAL tail would reference raw ids no reload preserves; adjacency across
// a markdown checkpoint is covered by the codec roundtrip tests and the
// Odyssey e2e. Never a variant-name comparison a future sidecar codec would
// silently drift past.

#[test]
fn opened_store_has_the_adjacency_of_the_graph_that_wrote_it() {
    for codec in SnapshotCodecKind::compiled_snapshot_containers() {
        let store = memory_store_with_codec(codec).unwrap();
        let mut wal = Wal::open(store.vfs(), "wal", 0).unwrap();
        let writer = Graph::default();
        commit(
            &writer,
            &mut wal,
            vec![
                create_node(0),
                create_node(1),
                create_node(2),
                create_rel(0, 0, 1, "A"),
                create_rel(1, 0, 2, "B"),
                create_rel(2, 1, 2, "A"),
            ],
        );
        checkpoint_with_lsn(&store, &writer, wal.lsn, None).unwrap();
        // The WAL tail: a delete of a checkpointed relationship, a moved
        // hop, and a relationship created and deleted after the checkpoint.
        commit(
            &writer,
            &mut wal,
            vec![create_rel(3, 0, 2, "A"), RedoOp::delete_rel(0)],
        );
        commit(
            &writer,
            &mut wal,
            vec![
                create_rel(4, 2, 0, "B"),
                RedoOp::set_rel_prop(2, "ts".into(), Value::Int(5)),
            ],
        );
        commit(&writer, &mut wal, vec![RedoOp::delete_rel(4)]);
        drop(wal);

        let expected = adjacency(&writer);
        for readonly in [false, true] {
            let (opened, _) = if readonly {
                open_store_readonly::<Graph>(&store).unwrap()
            } else {
                open_store::<Graph>(&store).unwrap()
            };
            assert_eq!(opened.commit_ts(), writer.commit_ts(), "{codec:?}");
            assert_eq!(adjacency(&opened), expected, "{codec:?}");
            // ADR-0850: a delete no pinned snapshot can see reclaims its
            // hops at commit, and the WAL tail's replay reclaims them
            // again at open — the tail's deletes hold no hops anywhere,
            // and no read at the commit timestamp sees them.
            for deleted in [0, 4] {
                let holders = hop_holders(&opened, deleted);
                let empty: [Vec<NodeId>; 2] = [vec![], vec![]];
                assert_eq!(holders, empty, "{codec:?}: {deleted}");
                let hidden = opened.rel_at(deleted, opened.commit_ts()).is_none();
                assert!(hidden, "{codec:?}: {deleted}");
            }
            assert_eq!(opened.all_rel_ids(), [1, 2, 3], "{codec:?}");
        }
    }
}

/// The wholesale build every fresh open runs emits the folded shape in its
/// one pass (ADR-0608): a restored chunk at the 4-hop break-even
/// (ADR-0599) seals, one a hop short stays delta. The `test-hooks`
/// sealed-chunk count is the emission's observable surface across the crate
/// boundary; 4 is the executor's `RESTORE_SEAL_HOPS`, the threshold the ADR
/// records.
#[test]
fn fresh_open_seals_the_four_hop_chunk_and_leaves_the_three_hop_one_delta() {
    for codec in SnapshotCodecKind::compiled_snapshot_containers() {
        let store = memory_store_with_codec(codec).unwrap();
        let mut wal = Wal::open(store.vfs(), "wal", 0).unwrap();
        let writer = Graph::default();
        commit(
            &writer,
            &mut wal,
            vec![
                create_node(0),
                create_node(1),
                create_node(2),
                create_node(3),
            ],
        );
        // Node 0's out-chunk of "LONG" holds 4 hops — the threshold; node
        // 2's out-chunk of "SHORT" holds 3, one short. Nodes 1 and 3 carry
        // the matching incoming chunks.
        let mut rels: Vec<RedoOp> = (0..4).map(|id| create_rel(id, 0, 1, "LONG")).collect();
        rels.extend((4..7).map(|id| create_rel(id, 2, 3, "SHORT")));
        commit(&writer, &mut wal, rels);
        checkpoint_with_lsn(&store, &writer, wal.lsn, None).unwrap();
        drop(wal);

        for readonly in [false, true] {
            let (opened, _) = if readonly {
                open_store_readonly::<Graph>(&store).unwrap()
            } else {
                open_store::<Graph>(&store).unwrap()
            };
            // The 4-hop chunk sealed, in both directions; the 3-hop one
            // stayed delta — no sealed chunk for its nodes.
            assert_eq!(opened.sealed_chunk_count(0, Side::Start), 1, "{codec:?}");
            assert_eq!(opened.sealed_chunk_count(1, Side::End), 1, "{codec:?}");
            assert_eq!(opened.sealed_chunk_count(2, Side::Start), 0, "{codec:?}");
            assert_eq!(opened.sealed_chunk_count(3, Side::End), 0, "{codec:?}");
        }
    }
}
