//! `--read-only` never rewrites a store written by an older release
//! (ADR-0127 §7, ADR-0136): the committed golden `.cl` bundles each carry
//! an older format marker, a checkpoint and a WAL tail, and a read-only
//! query over them leaves the file byte-identical. A writable open of the
//! same store migrates it at open, because these fixtures carry a WAL tail
//! to publish (ADR-0854 §1); the contrast case pins that the bytes do
//! change there — a read-only pin that could not fail would prove nothing.
//!
//! The bundle spelling needs the Parquet codec, so the suite compiles with
//! the `parquet` feature (every bundle that opens one).

#![cfg(feature = "parquet")]

use crate::support;

use std::path::PathBuf;

use support::{run_cli, tempdir, CliRunOptions as Opts};

const COUNT: &str = "MATCH (n) RETURN count(n) AS n";

/// The committed golden bundles, oldest first (`testdata/stores/README.md`).
fn golden_bundles() -> Vec<PathBuf> {
    relate_test_support::GOLDEN_STORE_SETS
        .iter()
        .map(|set| relate_test_support::golden_store(set, "graph.cl"))
        .collect()
}

#[test]
fn test_a_read_only_query_leaves_an_older_bundle_byte_identical() {
    for fixture in golden_bundles() {
        let dir = tempdir();
        let store = dir.path().join("store.cl");
        std::fs::copy(&fixture, &store).unwrap();
        let before = std::fs::read(&store).unwrap();
        let (status, stdout, stderr) = run_cli(
            Opts::new(&[
                "--jsonl",
                "--read-only",
                "--database",
                store.to_str().unwrap(),
                "-c",
                COUNT,
            ])
            .in_home(dir.path()),
        );
        assert!(status.success(), "{}: {stderr}", fixture.display());
        assert!(stdout.contains("\"n\""), "{}: {stdout}", fixture.display());
        assert_eq!(
            std::fs::read(&store).unwrap(),
            before,
            "{}: a --read-only query rewrote the store",
            fixture.display()
        );
    }
}

#[test]
fn test_a_writable_query_migrates_an_older_bundle() {
    let dir = tempdir();
    let store = dir.path().join("store.cl");
    std::fs::copy(&golden_bundles()[0], &store).unwrap();
    let before = std::fs::read(&store).unwrap();
    let (status, _stdout, stderr) = run_cli(
        Opts::new(&[
            "--jsonl",
            "--database",
            store.to_str().unwrap(),
            "-c",
            COUNT,
        ])
        .in_home(dir.path()),
    );
    assert!(status.success(), "{stderr}");
    assert_ne!(
        std::fs::read(&store).unwrap(),
        before,
        "a writable open of a store with a WAL tail migrates at open (ADR-0854 §1)"
    );
}
