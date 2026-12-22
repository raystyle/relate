//! ADR-0703 + ADR-0719: the Vortex shard codec installs when a source asks
//! for the store — never for an unopted open, so a Vortex snapshot format
//! named with no opt-in still fails closed — and a directory store's own
//! committed `relate.yaml` declaration is such a source: the open peeks
//! it before the store's codec resolves.
//!
//! A binary of its own (docs/testing/test-binaries.md's process-state
//! rule): the codec registry is process-wide, so the unopted half holds
//! only in a process where no earlier open installed it — one test, its
//! steps in order.

#![cfg(feature = "vortex-store")]

use relate::{Database, OpenOptions, SnapshotCodecKind};

#[test]
fn the_codec_installs_only_when_a_source_asks() {
    let dir = tempfile::tempdir().unwrap();
    let vortex = |path: &std::path::Path| {
        Database::open_with(
            path.to_str().unwrap(),
            OpenOptions {
                snapshot_codec: Some(SnapshotCodecKind::Vortex),
                ..OpenOptions::default()
            },
        )
    };

    // No source: the codec stays uninstalled, and the format refuses.
    let unopted = vortex(&dir.path().join("unopted"));
    assert!(unopted.is_err(), "no opt-in, no Vortex store");
    assert!(!SnapshotCodecKind::Vortex.is_compiled());

    // The store's committed declaration is a source: peeked before the
    // codec resolves, it installs the codec and the store attaches.
    let declared = dir.path().join("declared");
    std::fs::create_dir(&declared).unwrap();
    std::fs::write(
        declared.join(relate_core::STORE_CONFIG_FILE),
        "version: 1\npreview: [vortex-store]\n",
    )
    .unwrap();
    let db = vortex(&declared).expect("the declaration opts the store in");
    assert!(db.vortex_store_attached());
    assert!(SnapshotCodecKind::Vortex.is_compiled());
}
