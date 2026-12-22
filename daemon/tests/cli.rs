use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_relate-daemon"))
}

fn scratch() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!("relate-cli-{nanos}"));
    fs::create_dir_all(&path).unwrap();
    path
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(bin()).args(args).output().unwrap()
}

#[test]
fn query_without_a_daemon_opens_locally() {
    // Routing step 2: no daemon, not read-only — the CLI opens the store
    // in-process (taking the writer lease) instead of failing closed.
    let dir = scratch();
    let database = dir.join("a.rl");
    let output = run(&[
        "--runtime",
        dir.to_str().unwrap(),
        "--database",
        database.to_str().unwrap(),
        "CREATE (n:Person {name: 'Ada'})",
    ]);
    assert!(
        output.status.success(),
        "stdout {}\nstderr {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let output = run(&[
        "--runtime",
        dir.to_str().unwrap(),
        "--database",
        database.to_str().unwrap(),
        "MATCH (n) RETURN count(n)",
    ]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains('1'));
    // read-only against the missing store is still refused (MustExist).
    let output = run(&[
        "--runtime",
        dir.to_str().unwrap(),
        "--database",
        dir.join("missing.rl").to_str().unwrap(),
        "--read-only",
        "MATCH (n) RETURN count(n)",
    ]);
    assert!(!output.status.success());
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn start_then_two_databases_then_stop() {
    let dir = scratch();
    let runtime = dir.to_str().unwrap();
    let started = run(&["daemon", "start", "--runtime", runtime]);
    assert!(
        started.status.success(),
        "stdout {}\nstderr {}",
        String::from_utf8_lossy(&started.stdout),
        String::from_utf8_lossy(&started.stderr)
    );
    let created = run(&[
        "--runtime",
        runtime,
        "--database",
        dir.join("project-a.rl").to_str().unwrap(),
        "CREATE (n:Person {name: 'Ada'})",
    ]);
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let other = run(&[
        "--runtime",
        runtime,
        "--database",
        dir.join("project-b.rl").to_str().unwrap(),
        "--read-only",
        "MATCH (n) RETURN count(n)",
    ]);
    // read-only against a missing store is refused (MustExist): a typo'd
    // path cannot conjure an empty store.
    assert!(
        !other.status.success(),
        "a read of a missing store must fail: {}",
        String::from_utf8_lossy(&other.stderr)
    );
    let err = String::from_utf8_lossy(&other.stderr);
    assert!(err.contains("store not found"), "{err}");
    let again = run(&[
        "--runtime",
        runtime,
        "--database",
        dir.join("project-a.rl").to_str().unwrap(),
        "MATCH (n) RETURN count(n)",
    ]);
    assert!(String::from_utf8_lossy(&again.stdout).contains('1'));
    let stopped = run(&["daemon", "stop", "--runtime", runtime]);
    assert!(
        stopped.status.success(),
        "{}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && dir.join("relate.sock").exists() {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!dir.join("relate.sock").exists());
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn second_start_keeps_the_process_and_stop_is_repeatable() {
    let dir = scratch();
    let runtime = dir.to_str().unwrap();
    let started = run(&["daemon", "start", "--runtime", runtime]);
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    let pid = fs::read_to_string(dir.join("relate.pid")).unwrap();
    let again = run(&["daemon", "start", "--runtime", runtime]);
    assert!(
        again.status.success(),
        "{}",
        String::from_utf8_lossy(&again.stderr)
    );
    assert_eq!(fs::read_to_string(dir.join("relate.pid")).unwrap(), pid);

    let denied = run(&[
        "--runtime",
        runtime,
        "--database",
        dir.join("readonly.rl").to_str().unwrap(),
        "--read-only",
        "CREATE (n:Person {name: 'Ada'})",
    ]);
    assert!(!denied.status.success());
    let err = String::from_utf8_lossy(&denied.stderr);
    assert!(err.contains("read-only"), "{err}");
    let listed = run(&["daemon", "list", "--runtime", runtime]);
    assert!(
        listed.status.success(),
        "{}",
        String::from_utf8_lossy(&listed.stderr)
    );
    assert!(!String::from_utf8_lossy(&listed.stdout).contains("readonly.rl"));

    let schema = run(&["daemon", "list", "--runtime", runtime]);
    assert!(schema.status.success());

    assert!(run(&["daemon", "stop", "--runtime", runtime])
        .status
        .success());
    let stopped = run(&["daemon", "stop", "--runtime", runtime]);
    assert!(
        stopped.status.success(),
        "{}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    assert!(String::from_utf8_lossy(&stopped.stdout).contains("false"));
    let _ = fs::remove_dir_all(dir);
}
