//! The open's transient budget over the snapshot's own bytes (ADR-0664).
//! It reads the engine's charged `open_peak_transient_bytes`, not process
//! RSS, so it is independent of the allocator and of sibling tests; the
//! process-wide RSS gate lives alone in `open_peak_rss_churn.rs`.

use relate::test_opts::writable;
use relate::{Database, OpenOptions, SnapshotCodecKind};
use relate_test_support::{tree_bytes, uri};

fn open(path: &std::path::Path, codec: Option<SnapshotCodecKind>) -> Database {
    Database::open_with(
        uri(path),
        OpenOptions {
            snapshot_codec: codec,
            ..writable()
        },
    )
    .unwrap()
}

/// The open's transient budget over the snapshot's own bytes (ADR-0664,
/// ADR-0555): everything an open holds beyond the store's persisted bytes
/// — the staged install slices, the rebuild's partitions, the label cache
/// — is a fixed budget, not a multiple of the store. The load charges the
/// snapshot text and the staged slices (the same charge the rebuild's row
/// buffers take), so the reported peak is that real budget: whatever the
/// row count, it stays within one bound over the snapshot's bytes. The
/// JSON codec is forced beside the build's default (Parquet in a default
/// build), so the streaming loader's budget is gated in every build.
#[test]
fn open_peak_over_the_snapshots_own_bytes_is_a_fixed_budget() {
    let root = tempfile::tempdir().unwrap();
    for codec in [Some(SnapshotCodecKind::Json), None] {
        for items in [2_000, 40_000] {
            let path = root.path().join(format!("store-{items}-{:?}", codec));
            {
                let db = open(&path, codec);
                db.connect()
                    .unwrap()
                    .execute(&format!(
                        "UNWIND range(1, {items}) AS i \
                         CREATE (:Item {{id: i}})-[:NEXT]->(:Leaf {{id: i}})"
                    ))
                    .unwrap();
                db.checkpoint().unwrap();
            }
            let snapshot_bytes = tree_bytes(&path);
            let db = open(&path, codec);
            let peak = db.open_peak_transient_bytes();
            assert!(
                peak <= snapshot_bytes + 8 * 1024 * 1024,
                "codec={codec:?} items={items}: peak {peak} over snapshot {snapshot_bytes}"
            );
        }
    }
}
