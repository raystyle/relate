//! ADR-0824: the connection resolves a located error's position once, from
//! the statement it ran, whichever entry point rejected it.

use relate::Database;

#[test]
fn a_rejected_statement_carries_its_resolved_position() {
    let db = Database::open(":memory:").unwrap();
    let mut conn = db.connect().unwrap();
    let err = conn.query("MATCH (n)\nRETURN 1 AND 2").unwrap_err();
    let p = err.position().expect("a located error has a position");
    assert_eq!((p.line, p.column, p.offset), (2, 8, 17));
    assert_eq!(p.source_line, "RETURN 1 AND 2");
    // Display and classification are the unlocated error's.
    assert_eq!(err.to_string(), err.unlocated().to_string());
    assert_eq!(
        relate::error_info(&err),
        relate::error_info(err.unlocated())
    );
}

#[test]
fn classify_resolves_the_position_too() {
    let db = Database::open(":memory:").unwrap();
    let mut conn = db.connect().unwrap();
    let err = conn
        .classify("RETURN 1 AND 2", Default::default())
        .unwrap_err();
    assert_eq!(err.position().map(|p| p.column), Some(8));
}

#[test]
fn an_unlocated_error_has_no_position() {
    let db = Database::open(":memory:").unwrap();
    let mut conn = db.connect().unwrap();
    assert_eq!(conn.query("RETURN $missing").unwrap_err().position(), None);
}

#[test]
fn the_wire_envelope_carries_line_column_and_offset() {
    let db = Database::open(":memory:").unwrap();
    let mut conn = db.connect().unwrap();
    let located = relate::execute_wire(&mut conn, "RETURN 1 AND 2", None);
    assert!(located["error"].is_string());
    assert_eq!(
        (&located["line"], &located["column"], &located["offset"]),
        (&1.into(), &8.into(), &7.into())
    );
    // A parse error is located like any other: here, end of input.
    let parse = relate::execute_wire(&mut conn, "RETURN 1 +", None);
    assert_eq!(
        (&parse["line"], &parse["column"], &parse["offset"]),
        (&1.into(), &11.into(), &10.into())
    );
    let unlocated = relate::execute_wire(&mut conn, "RETURN $missing", None);
    assert!(unlocated["error"].is_string() && unlocated.get("line").is_none());
}
