//! `run_script_wire`: the script runner every binding shares (ADR-0131).

use relate::{run_script_wire, Database};

fn conn() -> (Database, relate::Connection) {
    let db = Database::open(":memory:").expect("open");
    let conn = db.connect().expect("connect");
    (db, conn)
}

#[test]
fn runs_each_statement_with_the_same_parameters() {
    let (_db, mut conn) = conn();
    let envelopes = run_script_wire(
        &mut conn,
        "CREATE (:T {v: $v}); CREATE (:T {v: $v + 1}); MATCH (t:T) RETURN sum(t.v) AS s",
        Some(r#"{"v": 1.0}"#),
    );
    assert_eq!(envelopes.len(), 3);
    assert_eq!(envelopes[0]["stats"]["nodes_created"], 1);
    assert_eq!(envelopes[2]["rows"][0]["s"], 3.0);
    assert!(envelopes.iter().all(|e| e["error"].is_null()));
}

#[test]
fn stops_after_the_first_error_and_keeps_earlier_statements() {
    let (_db, mut conn) = conn();
    let envelopes = run_script_wire(&mut conn, "CREATE (:A); RETURN 1 +; CREATE (:B)", None);
    assert_eq!(envelopes.len(), 2);
    assert!(envelopes[1]["error"].is_string());
    let count = run_script_wire(&mut conn, "MATCH (n) RETURN count(n) AS n", None);
    assert_eq!(count[0]["rows"][0]["n"], 1);
}

#[test]
fn blank_and_comment_only_scripts_run_nothing() {
    let (_db, mut conn) = conn();
    assert!(run_script_wire(&mut conn, "", None).is_empty());
    assert!(run_script_wire(&mut conn, "  // a note;\n/* another; */ ;", Some("")).is_empty());
}

#[test]
fn parameters_that_do_not_decode_run_nothing() {
    let (_db, mut conn) = conn();
    for params in ["[1]", "{", r#"{"p": 18446744073709551615}"#] {
        let envelopes = run_script_wire(&mut conn, "CREATE (:X)", Some(params));
        assert_eq!(envelopes.len(), 1, "{params}");
        assert!(envelopes[0]["error"].is_string(), "{params}");
    }
    let count = run_script_wire(&mut conn, "MATCH (n) RETURN count(n) AS n", None);
    assert_eq!(count[0]["rows"][0]["n"], 0);
}

#[test]
fn a_parameter_map_with_a_type_key_stays_a_map() {
    let (_db, mut conn) = conn();
    let envelopes = run_script_wire(
        &mut conn,
        "RETURN $p.__type AS t",
        Some(r#"{"p": {"__type": "point", "x": 1}}"#),
    );
    assert_eq!(envelopes[0]["rows"][0]["t"], "point");
}

#[test]
fn a_single_leading_bom_is_stripped_not_parsed() {
    // REL8-3054: a UTF-8 byte-order mark at the start of a script (Windows
    // PowerShell prepends one when piping) is input decoration — stripped
    // once, before splitting, so no statement ever sees it.
    let (_db, mut conn) = conn();
    let envelopes = run_script_wire(&mut conn, "\u{feff}CREATE (:A); RETURN 1 AS n", None);
    assert_eq!(envelopes.len(), 2);
    assert!(envelopes.iter().all(|e| e["error"].is_null()));
}

#[test]
fn a_bom_elsewhere_is_still_a_syntax_error() {
    // Only a *leading* BOM is decoration: mid-script (here, starting a
    // later statement) it is content, and the parser rejects it as an
    // invalid unicode character.
    let (_db, mut conn) = conn();
    let envelopes = run_script_wire(&mut conn, "RETURN 1; \u{feff}RETURN 2", None);
    assert_eq!(envelopes.len(), 2);
    assert!(envelopes[0]["error"].is_null());
    let error = envelopes[1]["error"]
        .as_str()
        .expect("error envelope is a string");
    assert!(
        error.contains("invalid unicode character"),
        "expected an invalid-unicode rejection, got: {error}"
    );
}
