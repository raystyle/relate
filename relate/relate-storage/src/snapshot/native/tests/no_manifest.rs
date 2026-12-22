//! A directory store whose `manifest.json` is gone while snapshot objects
//! remain is damaged, never empty: every open refuses it and nothing is
//! deleted. Also pins that a manifest naming a deleted part keeps its own
//! refusal and is left unchanged.
use super::super::super::*;
use super::super::*;
use super::harness::checkpoint_at;
use super::harness::*;
use crate::{memory_store, open_store, open_store_readonly, parse_uri, Wal};
use relate_executor::Graph;

/// Run `check` on a native directory store and on a memory store.
fn on_each_leg(check: impl Fn(crate::StoreTarget)) {
    let dir = tempfile::tempdir().unwrap();
    check(parse_uri(dir.path().join("db").to_str().unwrap()).unwrap());
    check(memory_store());
}

/// A store with one checkpoint.
fn checkpointed(target: crate::StoreTarget) -> crate::StoreTarget {
    let (vfs, prefix) = target.wal_vfs();
    let mut wal = Wal::open(vfs, prefix, 0).unwrap();
    let graph = Graph::default();
    commit_two_nodes(&graph, &mut wal);
    checkpoint_at(&target, &graph, wal.lsn, graph.commit_ts(), 1).unwrap();
    target
}

fn part_paths(target: &crate::StoreTarget) -> Vec<String> {
    let manifest = manifest(target);
    Kind::ALL
        .into_iter()
        .flat_map(|kind| kind.parts(&manifest).iter().map(|p| p.path.clone()))
        .collect()
}

/// A checkpointed store with the manifest removed, and its part paths.
struct Damaged {
    target: crate::StoreTarget,
    parts: Vec<String>,
}

impl Damaged {
    fn new(target: crate::StoreTarget) -> Self {
        let target = checkpointed(target);
        let parts = part_paths(&target);
        target.vfs.remove_file(MANIFEST_JSON).unwrap();
        Self { target, parts }
    }

    /// Every part the lost manifest selected is still there.
    fn assert_parts_kept(&self, consequence: &str) {
        for part in &self.parts {
            assert!(
                object_exists(&self.target, part).unwrap(),
                "{part} was {consequence}"
            );
        }
    }
}

/// The typed storage refusal an open must fail with.
fn refusal<T>(opened: crate::Result<T>) -> crate::Error {
    let Err(err) = opened else {
        panic!("the open must refuse");
    };
    assert!(matches!(err, crate::Error::Storage(_)), "{err}");
    err
}

/// The refusal names the missing manifest and the recovery.
fn assert_refused<T>(opened: crate::Result<T>) {
    let err = refusal(opened);
    let text = err.to_string();
    assert!(text.contains("manifest.json is missing"), "{text}");
    assert!(text.contains("Restore manifest.json"), "{text}");
}

#[test]
fn a_snapshot_load_refuses_parts_without_a_manifest() {
    on_each_leg(|target| {
        let damaged = Damaged::new(target);
        assert_refused(load_with_checkpoint_lsn::<Graph>(&damaged.target));
    });
}

#[test]
fn a_writable_open_refuses_and_keeps_every_part() {
    on_each_leg(|target| {
        let damaged = Damaged::new(target);
        assert_refused(open_store::<Graph>(&damaged.target));
        // The refused open is repeatable and deleted nothing.
        assert_refused(open_store::<Graph>(&damaged.target));
        damaged.assert_parts_kept("deleted");
    });
}

#[test]
fn a_read_only_open_refuses_parts_without_a_manifest() {
    on_each_leg(|target| {
        let damaged = Damaged::new(target);
        assert_refused(open_store_readonly::<Graph>(&damaged.target));
    });
}

#[test]
fn the_orphan_sweep_never_deletes_beside_a_missing_manifest() {
    on_each_leg(|target| {
        let damaged = Damaged::new(target);
        sweep_orphans(&damaged.target).unwrap();
        damaged.assert_parts_kept("swept");
    });
}

#[test]
fn a_retired_monolith_without_a_manifest_is_refused_too() {
    for kind in Kind::ALL {
        on_each_leg(|target| {
            put_object(&target, kind.legacy_names()[0], b"x").unwrap();
            assert_refused(open_store::<Graph>(&target));
        });
    }
}

#[test]
fn a_manifest_naming_a_deleted_part_refuses_and_stays_unchanged() {
    on_each_leg(|target| {
        let target = checkpointed(target);
        let before = get_object(&target, MANIFEST_JSON).unwrap();
        let part = part_paths(&target).remove(0);
        target.vfs.remove_file(&part).unwrap();
        let err = refusal(load_with_checkpoint_lsn::<Graph>(&target));
        assert!(err.to_string().contains(&part), "{err}");
        assert_eq!(get_object(&target, MANIFEST_JSON).unwrap(), before);
    });
}
