//! The streamed wire text (ADR-0950): `execute_wire_text` writes the same
//! envelope bytes as `execute_wire(..).to_string()` one row at a time, and
//! charges the output text against the workspace limit as it grows.

use crate::common;

use relate::{execute_wire, execute_wire_text, run_script_wire_text, Connection};

/// The timing members, which differ per run: the stamp's duration keys from
/// the canonical table, and the plan-cache outcome that rides beside them.
fn timing_keys() -> Vec<String> {
    let stamp = relate_model::wire::TimingStampMs {
        elapsed_ms: 0.0,
        parse_ms: 0.0,
        plan_ms: 0.0,
        execute_ms: 0.0,
        lex_parse_ms: 0.0,
        rewrite_ms: 0.0,
        lower_ms: 0.0,
        result_generation_ms: 0.0,
        plan_cache: "",
    };
    let mut keys: Vec<String> = stamp
        .to_timings_json()
        .as_object()
        .expect("the timings block is an object")
        .keys()
        .cloned()
        .collect();
    keys.push("plan_cache".into());
    keys
}

/// The envelope text with the timing members removed, in key order.
fn without_timings(text: &str) -> String {
    let mut value: serde_json::Value = serde_json::from_str(text).expect("the text is JSON");
    let object = value.as_object_mut().expect("an envelope object");
    // An error envelope carries no timings; a success envelope carries all.
    let is_error = !object["error"].is_null();
    for key in timing_keys() {
        let removed = object.remove(&key).is_some();
        assert!(removed || is_error, "the success envelope carries {key}");
    }
    value.to_string()
}

fn keys_in_order(text: &str) -> Vec<String> {
    let value: serde_json::Value = serde_json::from_str(text).expect("the text is JSON");
    value
        .as_object()
        .expect("an object")
        .keys()
        .cloned()
        .collect()
}

/// The rows member's bytes: from `"rows":[` to the `],"stats"` that follows.
fn rows_bytes(text: &str) -> &str {
    let start = text.find("\"rows\":[").expect("rows member");
    let end = text[start..]
        .find("],\"stats\"")
        .expect("stats follows rows")
        + start;
    &text[start..end]
}

fn assert_same_bytes(conn: &mut Connection, query: &str) {
    let text = execute_wire_text(conn, query, None);
    let tree = execute_wire(conn, query, None).to_string();
    assert_eq!(keys_in_order(&text), keys_in_order(&tree), "{query}");
    assert_eq!(without_timings(&text), without_timings(&tree), "{query}");
    assert_eq!(rows_bytes(&text), rows_bytes(&tree), "{query}");
}

#[test]
fn the_text_is_the_json_value_form_for_every_value_family() {
    let mut conn = common::fixtures::connection_with(relate::OpenOptions::default());
    common::rows::run(
        &mut conn,
        "CREATE (a:A:B {name: 'x', n: 1, tags: ['p', 'q']})-[:R {w: 2.5}]->(b:B {name: 'é\"\\n'})",
    );
    for query in [
        "RETURN 1 AS i, 9223372036854775807 AS big, -9223372036854775808 AS small, 1.5 AS f, \
         1e300 AS e, 0.1 AS tenth, 'é\"\\\\\\n\\u0001 😀' AS s, null AS n, true AS b, \
         [1, [2, {a: 3}], null] AS l, {k: 'v', z: {y: [1]}} AS m",
        "RETURN date('2020-01-02') AS d, datetime('2020-01-02T03:04:05Z') AS dt, \
         time('10:20:30Z') AS t, localtime('10:20') AS lt, duration('P1DT2H') AS du, \
         point({x: 1.0, y: 2.0}) AS p, point({latitude: 1.0, longitude: 2.0}) AS g",
        "MATCH (a:A)-[r:R]->(b) RETURN a, r, b, [a, r, b] AS parts",
        "MATCH p = (:A)-[:R]->(:B) RETURN p",
        "MATCH (n:Missing) RETURN n",
        "CREATE (:Z {k: 1})",
        "UNWIND range(1, 2500) AS i RETURN i, i * 1.5 AS f, toString(i) AS s",
        "RETURN 1 AS dup, 2 AS other",
        "RETURN 1 / 0 AS boom",
        "RETURN nope",
    ] {
        assert_same_bytes(&mut conn, query);
    }
}

#[test]
fn a_script_is_the_same_envelopes_in_text() {
    let mut conn = common::fixtures::connection_with(relate::OpenOptions::default());
    let texts = run_script_wire_text(
        &mut conn,
        "CREATE (:City {name: 'Oslo'}); MATCH (c:City) RETURN c.name AS name; RETURN nope; RETURN 1",
        None,
    );
    // The run stops after the first error: three envelopes, the last an error.
    assert_eq!(texts.len(), 3);
    assert!(texts[1].contains(r#""rows":[{"name":"Oslo"}]"#));
    assert!(texts[2].contains(r#""error":""#));
}

/// The smallest workspace limit (bytes) under which `run` succeeds, found by
/// bisection over `[lo, hi]`; `hi` must succeed.
fn smallest_admitting_limit(run: impl Fn(&mut Connection) -> bool) -> u64 {
    let (mut lo, mut hi) = (1u64 << 20, 256u64 << 20);
    assert!(
        run(&mut common::fixtures::workspace_capped(hi)),
        "the upper bound admits"
    );
    while hi - lo > 64 * 1024 {
        let mid = lo + (hi - lo) / 2;
        if run(&mut common::fixtures::workspace_capped(mid)) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    hi
}

const BIG_TEXT: &str =
    "UNWIND range(1, 60000) AS i RETURN i, 'a-long-enough-string-to-weigh-in-the-text-output' AS s";

#[test]
fn the_text_is_charged_against_the_workspace_limit_and_the_handle_survives() {
    let rows_only = smallest_admitting_limit(|conn| conn.query(BIG_TEXT).is_ok());
    let with_text = smallest_admitting_limit(|conn| {
        !is_error_envelope(&execute_wire_text(conn, BIG_TEXT, None))
    });
    assert!(
        with_text > rows_only,
        "the output text takes workspace beyond the retained rows: rows {rows_only} text {with_text}"
    );

    // Between the two limits the rows fit and the text does not: the typed
    // refusal comes back as the envelope's error, and the connection works on.
    let between = rows_only + (with_text - rows_only) / 2;
    let mut conn = common::fixtures::workspace_capped(between);
    let text = execute_wire_text(&mut conn, BIG_TEXT, None);
    assert!(
        text.contains("resource limit exceeded")
            && text.contains("concurrent-logical-workspace-limit"),
        "{}",
        &text[..text.len().min(300)]
    );
    let after = execute_wire_text(&mut conn, "RETURN 1 AS n", None);
    assert!(after.contains(r#""rows":[{"n":1}]"#), "{after}");
}

/// Whether an envelope text is an error envelope: the one spelling of the test.
fn is_error_envelope(text: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text).expect("the text is JSON")["error"].is_string()
}

const SCRIPT_ONE: &str =
    "UNWIND range(1, 20000) AS i RETURN i, 'a-long-enough-string-to-weigh-in-the-text-output' AS s";

/// Four statements whose texts each fit alone but not together.
fn four_statement_script() -> String {
    [SCRIPT_ONE; 4].join("; ")
}

#[test]
fn a_scripts_accumulated_texts_are_charged_and_a_refusal_stops_it() {
    let script = four_statement_script();
    let one = smallest_admitting_limit(|conn| {
        !is_error_envelope(&execute_wire_text(conn, SCRIPT_ONE, None))
    });
    let all = smallest_admitting_limit(|conn| {
        run_script_wire_text(conn, &script, None)
            .iter()
            .all(|t| !is_error_envelope(t))
    });
    assert!(
        all > one,
        "four texts together take more workspace than one: one {one} all {all}"
    );

    // At a limit that admits one text but not the script, the script stops at
    // the first statement whose text would cross it, with the typed refusal.
    let mut conn = common::fixtures::workspace_capped(one);
    let texts = run_script_wire_text(&mut conn, &script, None);
    let refused = texts.iter().filter(|t| is_error_envelope(t)).count();
    assert_eq!(
        refused, 1,
        "exactly one envelope is the refusal, and it ends the run"
    );
    let last = texts.last().expect("at least one envelope");
    assert!(
        last.contains("resource limit exceeded")
            && last.contains("concurrent-logical-workspace-limit"),
        "{}",
        &last[..last.len().min(300)]
    );
    // The connection works on, and the held texts were released.
    let after = execute_wire_text(&mut conn, "RETURN 1 AS n", None);
    assert!(after.contains(r#""rows":[{"n":1}]"#), "{after}");
}
