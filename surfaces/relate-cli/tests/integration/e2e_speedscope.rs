//! End-to-end tests for the CLI's speedscope output mode: a PROFILE
//! statement exported as one speedscope evented-profile JSON document
//! (loadable at https://www.speedscope.app), and the two non-PROFILE
//! error shapes.

use crate::support;

use support::{run_cli, tempdir, CliRunOptions as Opts};

#[derive(serde::Deserialize)]
struct SpeedscopeDoc {
    #[serde(rename = "$schema")]
    schema: String,
    shared: SpeedscopeShared,
    profiles: Vec<SpeedscopeProfile>,
}

#[derive(serde::Deserialize)]
struct SpeedscopeShared {
    frames: Vec<SpeedscopeFrame>,
}

#[derive(serde::Deserialize)]
struct SpeedscopeFrame {
    name: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SpeedscopeProfile {
    #[serde(rename = "type")]
    kind: String,
    unit: String,
    start_value: i64,
    end_value: i64,
    events: Vec<SpeedscopeEvent>,
}

#[derive(serde::Deserialize)]
struct SpeedscopeEvent {
    #[serde(rename = "type")]
    kind: EventKind,
    frame: usize,
    at: i64,
}

#[derive(serde::Deserialize)]
enum EventKind {
    #[serde(rename = "O")]
    Open,
    #[serde(rename = "C")]
    Close,
}

/// Validate the speedscope evented-profile contract on `stdout`: schema URL,
/// one evented nanosecond profile with a positive time span, non-empty framed
/// operators, and balanced non-decreasing O/C events (one O/C pair per frame).
fn assert_valid_speedscope_doc(stdout: &str) {
    assert_eq!(stdout.lines().count(), 1, "one compact line: {stdout}");
    let doc: SpeedscopeDoc = serde_json::from_str(stdout)
        .unwrap_or_else(|e| panic!("invalid speedscope JSON ({e}): {stdout}"));
    assert_eq!(
        doc.schema,
        "https://www.speedscope.app/file-format-schema.json"
    );
    assert_eq!(doc.profiles.len(), 1, "one profile: {stdout}");
    let profile = &doc.profiles[0];
    assert_eq!(profile.kind, "evented");
    assert_eq!(profile.unit, "nanoseconds");
    assert!(
        profile.start_value < profile.end_value,
        "the profile spans time: {stdout}"
    );
    // One frame per operator: every frame name is the operator plus its id,
    // and every frame opens and closes once.
    let frame_count = doc.shared.frames.len();
    assert!(frame_count > 0, "the profile has frames: {stdout}");
    assert_eq!(
        profile.events.len(),
        frame_count * 2,
        "one O and one C per frame: {stdout}"
    );
    for frame in &doc.shared.frames {
        let (op, id) = frame
            .name
            .rsplit_once(' ')
            .unwrap_or_else(|| panic!("frame name missing id: {stdout}"));
        assert!(!op.is_empty(), "operator name: {stdout}");
        assert!(id.parse::<i64>().is_ok(), "operator id: {stdout}");
    }
    // The event pairing: non-decreasing `at`, every O matched by its C,
    // well-nested, and every frame index opened exactly once.
    let mut prev_at: Option<i64> = None;
    let mut open: Vec<(usize, i64)> = Vec::new();
    let mut opened = vec![0usize; frame_count];
    for event in &profile.events {
        assert!(
            prev_at.is_none_or(|p| event.at >= p),
            "events are non-decreasing: {stdout}"
        );
        prev_at = Some(event.at);
        match event.kind {
            EventKind::Open => {
                assert!(
                    event.frame < frame_count,
                    "frame index out of bounds: {stdout}"
                );
                opened[event.frame] += 1;
                open.push((event.frame, event.at));
            }
            EventKind::Close => {
                let (open_frame, open_at) = open
                    .pop()
                    .unwrap_or_else(|| panic!("unbalanced events: {stdout}"));
                assert_eq!(
                    open_frame, event.frame,
                    "C matches the innermost O: {stdout}"
                );
                assert!(event.at >= open_at, "a closed interval: {stdout}");
            }
        }
    }
    assert!(open.is_empty(), "every O is closed: {stdout}");
    assert!(
        opened.iter().all(|&count| count == 1),
        "each frame opens once: {opened:?}: {stdout}"
    );
}

#[test]
fn speedscope_mode_exports_a_profile_as_evented_json() {
    // The full pipeline (flags -> REPL -> engine -> formatter): a PROFILE
    // statement over a small graph exports one evented profile — the
    // upstream file-format shape (schema URL, shared frames, one evented
    // profile, nanosecond units, balanced O/C events in non-decreasing
    // order).
    let (status, stdout, stderr) = run_cli(Opts::new(&[
        "--mode",
        "speedscope",
        "PROFILE CREATE (n:Person {name: 'Ada'}) RETURN n.name AS who",
    ]));
    assert!(status.success(), "exited non-zero: {stderr}");
    assert_valid_speedscope_doc(&stdout);
}

#[test]
fn speedscope_mode_exports_folded_eager_aggregation_and_wcoj_profiles() {
    let dir = tempdir();
    let db = dir.path().join("db");
    let db_str = db.to_str().expect("utf-8 db path");

    let (status, _, stderr) = run_cli(Opts::new(&[
        "-d",
        db_str,
        "CREATE (a:Person {name: 'Ada'}), (g:Person {name: 'Grace'}), \
         (r:Project {name: 'relate'}), (a)-[:WORKS_ON]->(r), (g)-[:WORKS_ON]->(r), \
         (x:N {id: 1})-[:K]->(y:N {id: 2})-[:K]->(z:N {id: 3})-[:K]->(x)",
    ]));
    assert!(status.success(), "seed failed: {stderr}");

    let queries = [
        "PROFILE MATCH (p:Person)-[:WORKS_ON]->(proj:Project) \
         WITH proj, count(p) AS people WHERE people > 1 \
         RETURN proj.name AS project, people",
        "PROFILE MATCH (p:Person)-[:WORKS_ON]->(proj:Project) \
         RETURN proj.name AS project, count(p) AS people",
        "PROFILE MATCH (a:N)-[:K]->(b:N) MATCH (b)-[:K]->(c:N) \
         MATCH (c)-[:K]->(a) RETURN count(*) AS tri",
        "PROFILE MATCH (a:N)-[:K]->(b:N) MATCH (b)-[:K]->(c:N) \
         MATCH (c)-[:K]->(a) RETURN a.id, b.id, c.id",
    ];

    for query in queries {
        let (status, stdout, stderr) =
            run_cli(Opts::new(&["-d", db_str, "--mode", "speedscope", query]));
        assert!(status.success(), "{query} failed: {stderr}");
        assert_valid_speedscope_doc(&stdout);
    }
}

#[test]
fn speedscope_mode_without_profile_times_exits_non_zero() {
    // Both non-PROFILE shapes are the same honest error: a plain query
    // (no plan tree) and an EXPLAIN tree (no per-operator metrics) —
    // there are no times to export, and an empty profile would
    // misrepresent the run.
    for query in ["RETURN 1", "EXPLAIN RETURN 1"] {
        let (status, stdout, stderr) = run_cli(Opts::new(&["--mode", "speedscope", query]));
        assert!(!status.success(), "{query} exited zero: {stdout}");
        assert!(stdout.is_empty(), "{query} stdout: {stdout}");
        assert!(
            stderr.contains("speedscope mode requires a PROFILE statement"),
            "{query} stderr: {stderr}"
        );
    }
}
