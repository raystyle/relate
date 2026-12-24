//! Telemetry coverage: opt-in via `RELATE_TELEMETRY`, the L1 file
//! lane emits OTLP-span-shaped JSONL events for the burial points
//! (statement, open, close); the default (unset) is fully off, and a
//! missing endpoint degrades the L2 lane to no-op.

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

// The two scenarios share the process-wide sink static, so they run
// as one test: one process, one sink — the same constraint production
// has.

fn scratch() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!("relate-tlm-{nanos}"));
    fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn events_land_in_the_log_file_span_shaped() {
    let dir = scratch();
    let runtime = dir.join("rt");
    fs::create_dir_all(&runtime).unwrap();
    // Opt in to the L1 lane explicitly; the L2 lane stays off (no
    // OTEL_EXPORTER_OTLP_ENDPOINT in the test env, and tests never set
    // it — a set value would post).
    std::env::set_var("RELATE_TELEMETRY", "file");
    std::env::remove_var("OTEL_EXPORTER_OTLP_ENDPOINT");

    relate_daemon::telemetry::init_for_tests(&runtime);
    let manager = relate_daemon::StoreManager::new();
    let store = dir
        .join("s.cypherlite")
        .to_string_lossy()
        .replace('\\', "/");
    manager.open(&store, true, Default::default()).unwrap();
    manager
        .execute(&store, "CREATE (n:T {v: 1})", false)
        .unwrap();
    manager
        .execute(&store, "MATCH (n) RETURN count(n)", true)
        .unwrap();
    manager.close(&store).unwrap();

    let log = fs::read_to_string(runtime.join("telemetry.log")).unwrap();
    let events: Vec<serde_json::Value> = log
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let names: Vec<&str> = events.iter().filter_map(|e| e["name"].as_str()).collect();
    assert!(
        names.contains(&"db.open") && names.contains(&"db.execute") && names.contains(&"db.close"),
        "the burial points all fire: {names:?}"
    );
    // Span shape: an execute event carries OTLP span fields and the
    // statement attributes.
    let execute = events
        .iter()
        .find(|e| e["name"] == "db.execute")
        .expect("an execute event");
    assert!(execute["traceId"].as_str().is_some_and(|t| t.len() == 32));
    assert!(execute["spanId"].as_str().is_some_and(|s| s.len() == 16));
    assert!(execute["attributes"]["is_write"].as_bool() == Some(true));
    assert!(execute["attributes"]["ok"].as_bool() == Some(true));
    let elapsed = execute["endTimeUnixNano"]
        .as_str()
        .and_then(|t| t.parse::<u128>().ok())
        .zip(
            execute["startTimeUnixNano"]
                .as_str()
                .and_then(|t| t.parse::<u128>().ok()),
        );
    assert!(
        elapsed.is_some_and(|(end, start)| end > start),
        "the span has a positive duration"
    );

    // The refusal case rides the same sink (the second scenario): a
    // read against a missing store is an event with ok=false and the
    // error class attached.
    let missing = dir
        .join("missing.cypherlite")
        .to_string_lossy()
        .replace('\\', "/");
    let error = manager
        .execute(&missing, "MATCH (n) RETURN count(n)", true)
        .unwrap_err();
    assert!(!error.is_locked());

    let log = fs::read_to_string(runtime.join("telemetry.log")).unwrap();
    let failed: Vec<serde_json::Value> = log
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .filter(|e: &serde_json::Value| e["name"] == "db.execute" && e["attributes"]["ok"] == false)
        .collect();
    assert!(!failed.is_empty(), "the refusal is an event with ok=false");
    assert!(failed[0]["attributes"]["error"].as_str().is_some());

    // The default-off phase rides the same process (env is
    // process-global): unset the opt-in, re-init, act — nothing lands.
    std::env::remove_var("RELATE_TELEMETRY");
    relate_daemon::telemetry::init_for_tests(&runtime);
    let before = fs::read_to_string(runtime.join("telemetry.log"))
        .map(|log| log.lines().count())
        .unwrap_or(0);
    manager.open(&store, true, Default::default()).unwrap();
    manager
        .execute(&store, "CREATE (n:Off {v: 1})", false)
        .unwrap();
    let after = fs::read_to_string(runtime.join("telemetry.log"))
        .map(|log| log.lines().count())
        .unwrap_or(0);
    assert_eq!(
        before, after,
        "the default (no RELATE_TELEMETRY) must write nothing"
    );
    let _ = fs::remove_dir_all(dir);
}
