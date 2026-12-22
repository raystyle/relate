//! The catalog procedures' column contract (the concluding-CALL columns
//! fix, gh #1194): a standalone catalog call on a fresh store answers its
//! signature column with no rows — route-agnostic header/row shape, so it
//! lives beside (not inside) the counts-vs-walk route tests in
//! `catalog_procedures_counts.rs`; `common::fixtures::LABELS_QUERY` is the one
//! spelling of the yielded projection every catalog suite consults.

use crate::common;

/// A standalone catalog call on a fresh store answers its signature
/// column with no rows (gh #1194): agents read the column list to learn
/// a procedure's output shape, and the first call on an empty store is
/// exactly when they do that — an empty list there reads as "this
/// procedure returns nothing" instead of "no rows yet". The public
/// header (every surface reads it) carries the column; the rows stay
/// empty. The `YIELD … RETURN` spelling beside it keeps its column
/// either way.
#[test]
fn standalone_catalog_calls_answer_their_signature_columns_on_an_empty_store() {
    for (statement, column) in [
        ("CALL db.labels()", "label"),
        ("CALL db.relationshipTypes()", "relationshipType"),
        ("CALL db.propertyKeys()", "propertyKey"),
        (common::fixtures::LABELS_QUERY, "label"),
    ] {
        let mut c = common::fixtures::connection();
        let result = common::rows::run(&mut c, statement);
        assert_eq!(result.header.columns, [column], "{statement}");
        assert!(result.rows.is_empty(), "{statement}");
    }
}

/// The two spellings agree once rows exist: the standalone call's columns
/// are the row's visible keys — the same `label` the `YIELD … RETURN`
/// projection names, with the same rows.
#[test]
fn catalog_call_columns_agree_once_rows_exist() {
    let mut c = common::fixtures::connection();
    common::rows::run(&mut c, "CREATE (:A {p: 1})");
    for statement in ["CALL db.labels()", common::fixtures::LABELS_QUERY] {
        let result = common::rows::run(&mut c, statement);
        assert_eq!(result.header.columns, ["label"], "{statement}");
        assert_eq!(
            result.rows,
            vec![vec![common::values::string("A")]],
            "{statement}"
        );
    }
}
