use super::*;
use relate_executor::Graph;

#[test]
fn sharded_checkpoint_roundtrips() {
    let store = memory_store();
    let (g, mut wal) = person_ada();
    checkpoint_with_lsn(&store, &g, wal.lsn, None).unwrap();
    let cut = wal.rotate().unwrap();
    wal.recycle(cut).unwrap();
    let loaded = load_with_wal::<relate_executor::Graph>(&store, &wal).unwrap();
    assert_eq!(loaded.live_node_count(), 1);
    let m = snapshot::native::read_manifest_for_test(&store)
        .unwrap()
        .unwrap();
    assert_eq!(m.format_version, 9);
    assert!(!m.node_parts.is_empty());
    assert!(m.node_parts[0].path.starts_with("nodes/"));
    assert!(snapshot_data_bytes(&store).unwrap() > 0);
}

#[test]
fn dirty_window_skips_unchanged_shard() {
    let store = memory_store();
    let g = Graph::default();
    let mut wal = Wal::memory();
    commit_two_nodes(&g, &mut wal);
    let ts = g.commit_ts();
    snapshot::native::checkpoint_at_with_bytes(&store, &g, wal.lsn, ts, 1, None).unwrap();
    let before = on_disk_manifest(&store);
    assert_eq!(before.format_version, 9);
    assert_eq!(before.node_parts.len(), 2);

    // Steady state: an unchanged checkpoint keeps every part.
    snapshot::native::checkpoint_at_with_bytes(&store, &g, wal.lsn, ts, 1, None).unwrap();
    let steady = on_disk_manifest(&store);
    let paths = |m: &crate::Manifest| {
        m.node_parts
            .iter()
            .map(|p| p.path.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(paths(&steady), paths(&before));

    // The same store as a pre-vector-column wide manifest: version 7.
    rewrite_json_object(&store, "manifest.json", |manifest| {
        manifest["format_version"] = serde_json::Value::from(7);
    });
    snapshot::native::checkpoint_at_with_bytes(&store, &g, wal.lsn, ts, 1, None).unwrap();
    let after = on_disk_manifest(&store);
    assert_eq!(after.format_version, 9);
    assert!(
        paths(&after).iter().all(|p| !paths(&before).contains(p)),
        "every part was rewritten into a fresh generation: {:?} vs {:?}",
        paths(&before),
        paths(&after)
    );
}
