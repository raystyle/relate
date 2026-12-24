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

#[test]
fn db_family_requires_the_daemon_and_manages_the_registry() {
    let dir = scratch();
    let runtime = dir.to_str().unwrap();
    // No daemon: management refuses to run (never opens locally).
    let denied = run(&["db", "list", "--runtime", runtime]);
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("not running"));
    // Start the daemon, open two stores — one with faces, one bare.
    run(&["daemon", "start", "--runtime", runtime]);
    let a = dir.join("a.rl").to_string_lossy().replace('\\', "/");
    let b = dir.join("b.rl").to_string_lossy().replace('\\', "/");
    let opened = run(&[
        "db",
        "open",
        "--database",
        &a,
        "--bolt",
        "--mcp",
        "--runtime",
        runtime,
    ]);
    assert!(
        opened.status.success(),
        "{}",
        String::from_utf8_lossy(&opened.stderr)
    );
    let bare = run(&["db", "open", "--database", &b, "--runtime", runtime]);
    assert!(
        bare.status.success(),
        "{}",
        String::from_utf8_lossy(&bare.stderr)
    );
    // db list names both; a carries bolt and mcp addresses.
    let listed = run(&["db", "list", "--runtime", runtime]);
    let body = String::from_utf8_lossy(&listed.stdout);
    assert!(body.contains(&a) && body.contains(&b), "{body}");
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    let a_entry = parsed["stores"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["database"].as_str() == Some(a.as_str()))
        .unwrap()
        .clone();
    assert!(a_entry["bolt"].as_str().is_some(), "{a_entry}");
    assert!(a_entry["mcp"].as_str().is_some(), "{a_entry}");
    // serve --http opens http for every registry store (idempotent).
    let served = run(&["serve", "--http", "--runtime", runtime]);
    assert!(
        served.status.success(),
        "{}",
        String::from_utf8_lossy(&served.stderr)
    );
    let listed = run(&["db", "list", "--runtime", runtime]);
    let body = String::from_utf8_lossy(&listed.stdout);
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    for store in parsed["stores"].as_array().unwrap() {
        assert!(
            store["http"].as_str().is_some_and(|a| a.contains(':')),
            "serve must open http for every store: {store}"
        );
    }
    let again = run(&["serve", "--http", "--runtime", runtime]);
    assert!(again.status.success());
    // db close stops the store and its faces with it.
    let closed = run(&["db", "close", "--database", &a, "--runtime", runtime]);
    assert!(closed.status.success());
    let listed = run(&["db", "list", "--runtime", runtime]);
    let body = String::from_utf8_lossy(&listed.stdout);
    assert!(!body.contains("a.rl"), "{body}");
    assert!(body.contains("b.rl"), "{body}");
    run(&["daemon", "stop", "--runtime", runtime]);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn bare_query_uses_the_default_store() {
    // Zero-setup: --runtime with no --database names the runtime's
    // default store; the first write creates it. (Without --runtime a
    // pure bare statement rides the upstream :memory: session — the
    // fork/upstream boundary, e2e_agent_mode's contract.)
    let dir = scratch();
    let runtime = dir.join("rt");
    let created = run(&[
        "--runtime",
        runtime.to_str().unwrap(),
        "CREATE (n:D {v: 1})",
    ]);
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    assert!(runtime.join("default.cypherlite").exists());
    let read = run(&[
        "--runtime",
        runtime.to_str().unwrap(),
        "MATCH (n) RETURN count(n)",
    ]);
    assert!(String::from_utf8_lossy(&read.stdout).contains('1'));
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn mcp_db_tools_manage_the_local_registry() {
    // No daemon: the MCP session's db_* tools act on this process's
    // registry (the local form), and the daemon relay carries the same
    // vocabulary over IPC.
    let dir = scratch();
    let new_store = dir.join("fresh.cypherlite");
    let input = format!(
        concat!(
            "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":",
            "{{\"protocolVersion\":\"2024-11-05\",\"capabilities\":{{}},",
            "\"clientInfo\":{{\"name\":\"t\",\"version\":\"0\"}}}}}}\n",
            "{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":",
            "{{\"name\":\"db_open\",\"arguments\":{{\"database\":\"{db}\"}}}}}}\n",
            "{{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":",
            "{{\"name\":\"db_list\",\"arguments\":{{}}}}}}\n",
            "{{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":",
            "{{\"name\":\"db_close\",\"arguments\":{{\"database\":\"{db}\"}}}}}}\n",
            "{{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/call\",\"params\":",
            "{{\"name\":\"db_list\",\"arguments\":{{}}}}}}\n"
        ),
        db = new_store.to_string_lossy().replace('\\', "/")
    );
    let output = Command::new(bin())
        .args([
            "mcp",
            "--runtime",
            dir.join("rt").to_str().unwrap(),
            "--database",
            dir.join("seed.cypherlite").to_str().unwrap(),
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            child.stdin.as_mut().unwrap().write_all(input.as_bytes())?;
            child.wait_with_output()
        })
        .unwrap();
    let body = String::from_utf8_lossy(&output.stdout);
    let id5 = body.lines().last().unwrap_or_default();
    assert!(
        !id5.contains("fresh"),
        "the closed store must be gone: {body}"
    );
    let _ = fs::remove_dir_all(dir);
}
