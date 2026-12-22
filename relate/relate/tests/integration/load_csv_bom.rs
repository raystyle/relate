use relate::Value;

use crate::common;
use common::load_csv::{csv, store_with};
use common::values::{string, strings};

/// A UTF-8 byte-order mark at byte 0 is not part of the first header: the
/// first column is `id`, not `\u{FEFF}id`, so `r.id` finds the value.
#[test]
fn a_leading_utf8_bom_is_not_part_of_the_first_header() {
    let (_dir, db) = store_with("bom.csv", b"\xEF\xBB\xBFid\n1\n2\n");
    let mut conn = db.connect().unwrap();
    let rows = conn
        .query("LOAD CSV WITH HEADERS FROM 'file:///bom.csv' AS r RETURN r.id AS i")
        .unwrap()
        .rows;
    assert_eq!(rows, vec![vec![string("1")], vec![string("2")]]);
    let rows = conn
        .query("LOAD CSV WITH HEADERS FROM 'bom.csv' AS r RETURN keys(r) AS k")
        .unwrap()
        .rows;
    assert_eq!(rows[0], vec![strings(&["id"])]);
}

#[test]
fn a_leading_utf8_bom_is_not_part_of_the_first_list_cell() {
    let (_dir, db) = store_with("bom.csv", b"\xEF\xBB\xBFid\n1\n2\n");
    assert_eq!(
        csv(&db, "bom.csv").unwrap(),
        vec![
            vec![strings(&["id"])],
            vec![strings(&["1"])],
            vec![strings(&["2"])],
        ]
    );
}

#[test]
fn a_leading_utf8_bom_before_a_quoted_header_is_dropped() {
    let (_dir, db) = store_with("quoted.csv", b"\xEF\xBB\xBF\"id\"\n1\n");
    let mut conn = db.connect().unwrap();
    let rows = conn
        .query("LOAD CSV WITH HEADERS FROM 'quoted.csv' AS r RETURN r.id AS i")
        .unwrap()
        .rows;
    assert_eq!(rows, vec![vec![string("1")]]);
}

#[test]
fn a_bom_only_source_has_no_rows() {
    let (_dir, db) = store_with("bom_only.csv", b"\xEF\xBB\xBF");
    assert!(csv(&db, "bom_only.csv").unwrap().is_empty());
    let mut conn = db.connect().unwrap();
    let rows = conn
        .query("LOAD CSV WITH HEADERS FROM 'bom_only.csv' AS r RETURN r")
        .unwrap()
        .rows;
    assert!(rows.is_empty());
}

/// Only the one leading mark goes: a second one is data and stays in the
/// header, as does one inside a field.
#[test]
fn only_one_leading_utf8_bom_is_dropped() {
    let (_dir, db) = store_with("double.csv", b"\xEF\xBB\xBF\xEF\xBB\xBFid\n1\n");
    let mut conn = db.connect().unwrap();
    let rows = conn
        .query("LOAD CSV WITH HEADERS FROM 'double.csv' AS r RETURN r.id AS i, r.`\u{FEFF}id` AS b")
        .unwrap()
        .rows;
    assert_eq!(rows, vec![vec![Value::Null, string("1")]]);

    let (_dir, db) = store_with("inner.csv", b"id,x\n1,\xEF\xBB\xBFa\n");
    let mut conn = db.connect().unwrap();
    let rows = conn
        .query("LOAD CSV WITH HEADERS FROM 'inner.csv' AS r RETURN r.x AS x")
        .unwrap()
        .rows;
    assert_eq!(rows, vec![vec![string("\u{FEFF}a")]]);
}

/// A `Missing end quote` position counts from the first character after the
/// mark.
#[test]
fn a_leading_utf8_bom_does_not_shift_an_open_quote_position() {
    let (_dir, db) = store_with("open.csv", b"\xEF\xBB\xBFid\n\"open\n");
    let mut conn = db.connect().unwrap();
    let message = conn
        .query("LOAD CSV FROM 'open.csv' AS r RETURN r")
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("Missing end quote at position 3"),
        "{message}"
    );
}
