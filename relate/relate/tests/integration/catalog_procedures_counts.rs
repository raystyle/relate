//! `db.labels` and `db.relationshipTypes` answer from the maintained
//! per-label and per-type counts when the view is exact, and from a graph
//! walk otherwise. Both routes must answer the same names: after deletes,
//! label removal, and from inside a transaction that holds uncommitted
//! writes (the walk route).

use crate::common;

#[test]
fn names_track_deletes_and_label_removal() {
    let mut c = common::fixtures::connection();
    common::rows::run(&mut c, "CREATE (:A)-[:R]->(:B:C), (:A)-[:S]->(:A)");
    assert_eq!(
        common::rows::column_strings(&mut c, common::fixtures::LABELS_QUERY),
        ["A", "B", "C"]
    );
    assert_eq!(
        common::rows::column_strings(&mut c, common::fixtures::TYPES_QUERY),
        ["R", "S"]
    );

    common::rows::run(&mut c, "MATCH (n:B) REMOVE n:C");
    common::rows::run(&mut c, "MATCH (n:B) DETACH DELETE n");
    assert_eq!(
        common::rows::column_strings(&mut c, common::fixtures::LABELS_QUERY),
        ["A"]
    );
    assert_eq!(
        common::rows::column_strings(&mut c, common::fixtures::TYPES_QUERY),
        ["S"]
    );

    common::rows::run(&mut c, "MATCH (n) DETACH DELETE n");
    assert!(common::rows::column_strings(&mut c, common::fixtures::LABELS_QUERY).is_empty());
    assert!(common::rows::column_strings(&mut c, common::fixtures::TYPES_QUERY).is_empty());
}

#[test]
fn an_open_transaction_sees_its_own_uncommitted_names() {
    let mut c = common::fixtures::connection();
    common::rows::run(&mut c, "CREATE (:A)");
    c.begin().unwrap();
    common::rows::run(&mut c, "CREATE (:Z)-[:T]->(:A)");
    assert_eq!(
        common::rows::column_strings(&mut c, common::fixtures::LABELS_QUERY),
        ["A", "Z"]
    );
    assert_eq!(
        common::rows::column_strings(&mut c, common::fixtures::TYPES_QUERY),
        ["T"]
    );
    c.rollback().unwrap();
    assert_eq!(
        common::rows::column_strings(&mut c, common::fixtures::LABELS_QUERY),
        ["A"]
    );
    assert!(common::rows::column_strings(&mut c, common::fixtures::TYPES_QUERY).is_empty());
}
