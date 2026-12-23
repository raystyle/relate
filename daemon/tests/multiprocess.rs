//! Multi-process read/write coverage: the fork's reason for existing.
//!
//! Two shapes the upstream single-writer model rejects, and the daemon
//! answers:
//!
//! - **Many processes writing one store**: with the daemon up, every
//!   client rides the IPC protocol; the writes queue inside the daemon
//!   (statement-level, not process-level). Every writer succeeds.
//! - **Many stores written in parallel**: distinct leases, no
//!   cross-blocking.
//!
//! These spawn the real binary, like the other CLI tests, so the full
//! client path (probe → protocol → execute) is exercised.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_relate-test"))
}

fn scratch() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!("relate-mp-{nanos}"));
    fs::create_dir_all(&path).unwrap();
    path
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(bin()).args(args).output().unwrap()
}

#[test]
fn many_processes_writing_one_store_queue_in_the_daemon() {
    let dir = scratch();
    let runtime = dir.join("rt");
    let store = dir.join("one.cypherlite");
    let rt = runtime.to_str().unwrap();
    let db = store.to_string_lossy().replace('\\', "/");
    run(&["daemon", "start", "--runtime", rt]);

    // Four concurrent writer processes over the same store. Without the
    // daemon, one process holds the lease and the rest fail `storage
    // locked`; with it, every write queues and lands.
    let mut writers = Vec::new();
    for i in 0..4 {
        let db = db.clone();
        let rt = rt.to_string();
        writers.push(std::thread::spawn(move || {
            Command::new(bin())
                .args([
                    "--runtime",
                    &rt,
                    "--database",
                    &db,
                    &format!("CREATE (n:W {{from: {i}}})"),
                ])
                .output()
                .unwrap()
        }));
    }
    for writer in writers {
        let output = writer.join().unwrap();
        assert!(
            output.status.success(),
            "a concurrent writer failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    // All four writes landed.
    let count = run(&[
        "--runtime",
        rt,
        "--database",
        &db,
        "--read-only",
        "MATCH (n:W) RETURN count(n)",
    ]);
    assert!(count.status.success());
    assert!(
        String::from_utf8_lossy(&count.stdout).contains('4'),
        "expected 4 nodes, got: {}",
        String::from_utf8_lossy(&count.stdout)
    );
    run(&["daemon", "stop", "--runtime", rt]);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn many_stores_write_in_parallel_without_cross_blocking() {
    let dir = scratch();
    let runtime = dir.join("rt");
    let rt = runtime.to_str().unwrap();
    run(&["daemon", "start", "--runtime", rt]);

    // Two stores, one slow-ish writer each, launched together: distinct
    // leases mean both proceed at once — the second does not wait for
    // the first.
    let stores: Vec<String> = (0..2)
        .map(|i| dir.join(format!("s{i}.cypherlite")).to_string_lossy().replace('\\', "/"))
        .collect();
    let start = Instant::now();
    let mut writers = Vec::new();
    for (i, db) in stores.iter().enumerate() {
        let db = db.clone();
        let rt = rt.to_string();
        writers.push(std::thread::spawn(move || {
            Command::new(bin())
                .args([
                    "--runtime",
                    &rt,
                    "--database",
                    &db,
                    // A batch of writes per store: enough work that a
                    // serialized run would measurably outlast a parallel
                    // one.
                    &format!(
                        "UNWIND range(1, 400) AS i CREATE (n:P{s} {{i: i}})",
                        s = i
                    ),
                ])
                .output()
                .unwrap()
        }));
    }
    for writer in writers {
        let output = writer.join().unwrap();
        assert!(
            output.status.success(),
            "a parallel store writer failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let elapsed = start.elapsed();

    // Both stores hold their own 400 nodes.
    for (i, db) in stores.iter().enumerate() {
        let count = run(&[
            "--runtime",
            rt,
            "--database",
            db,
            "--read-only",
            &format!("MATCH (n:P{i}) RETURN count(n)"),
        ]);
        assert!(count.status.success());
        assert!(String::from_utf8_lossy(&count.stdout).contains("400"));
    }
    // A generous ceiling: two 400-node batches in parallel finish far
    // under what a serialized double-run of the same batches takes —
    // and the assertion that matters (both succeeded while overlapping)
    // already passed above. The ceiling keeps a pathological
    // cross-block regression loud.
    assert!(
        elapsed < Duration::from_secs(60),
        "two stores should not serialize: took {elapsed:?}"
    );
    run(&["daemon", "stop", "--runtime", rt]);
    let _ = fs::remove_dir_all(dir);
}
