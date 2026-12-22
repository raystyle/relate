//! The uniqueness constraint an import declares on each id column (ADR-0940).

use relate::Database;
use relate_import::{run, OnError, Options};

use crate::support::*;

fn range_indexes_on(db: &Database, label: &str) -> i64 {
    count(
        db,
        &format!(
            "SHOW INDEXES YIELD type, labelsOrTypes WHERE type = 'RANGE' AND '{label}' IN labelsOrTypes RETURN count(*)"
        ),
    )
}

#[test]
fn the_default_import_owns_each_id_index_with_a_uniqueness_constraint() {
    let dir = tempfile::tempdir().unwrap();
    let people = write(
        dir.path(),
        "people.csv",
        "id:ID(Person),name\n1,ada\n2,bob\n3,cy\n",
    );
    let knows = write(
        dir.path(),
        "knows.csv",
        ":START_ID(Person),:END_ID(Person)\n1,2\n2,3\n",
    );
    let db_path = dir.path().join("store");
    let report = run(&opts(
        &db_path,
        &[format!("Person={people}")],
        &[format!("KNOWS={knows}")],
    ))
    .unwrap();
    assert_eq!(report.constraints, vec![":Person(id)".to_string()]);
    assert_eq!(report.indexes, vec![":Person(id)".to_string()]);

    let db = open_store(&db_path);
    assert_eq!(
        count(
            &db,
            "SHOW CONSTRAINTS YIELD type, ownedIndex WHERE type = 'NODE_PROPERTY_UNIQUENESS' AND ownedIndex = 'import_Person_id' RETURN count(*)"
        ),
        1
    );
    // the constraint's index is the one index on the property, never a second
    assert_eq!(range_indexes_on(&db, "Person"), 1);
}

#[test]
fn a_later_duplicate_id_is_refused_and_merge_finds_the_node() {
    let dir = tempfile::tempdir().unwrap();
    let people = write(
        dir.path(),
        "people.csv",
        "id:ID(Person),name\n1,ada\n2,bob\n",
    );
    let db_path = dir.path().join("store");
    run(&opts(&db_path, &[format!("Person={people}")], &[])).unwrap();
    let db = open_store(&db_path);

    assert!(refused(&db, "CREATE (:Person {id: 1, name: 'dup'})"));
    assert_eq!(count(&db, "MATCH (p:Person {id: 1}) RETURN count(p)"), 1);
    // MERGE on the id matches the imported node and creates a missing one
    assert_eq!(text(&db, "MERGE (p:Person {id: 1}) RETURN p.name"), "ada");
    db.connect()
        .unwrap()
        .query("MERGE (p:Person {id: 7}) ON CREATE SET p.name = 'new'")
        .unwrap();
    assert_eq!(count(&db, "MATCH (p:Person) RETURN count(p)"), 3);
    assert!(refused(&db, "MATCH (p:Person {id: 2}) SET p.id = 1"));
}

#[test]
fn every_label_of_a_multi_label_group_and_every_file_of_a_group_is_constrained() {
    let dir = tempfile::tempdir().unwrap();
    let a = write(dir.path(), "a.csv", "id:ID(G),name\n1,ada\n2,bob\n");
    let b = write(dir.path(), "b.csv", "id:ID(G),name\n3,cy\n");
    let db_path = dir.path().join("store");
    let report = run(&opts(&db_path, &[format!("A:B={a},{b}")], &[])).unwrap();
    assert_eq!(report.constraints.len(), 2);
    let db = open_store(&db_path);
    assert_eq!(range_indexes_on(&db, "A"), 1);
    assert_eq!(range_indexes_on(&db, "B"), 1);
    assert!(refused(&db, "CREATE (:A {id: 3})"));
    assert!(refused(&db, "CREATE (:B {id: 1})"));
    // an id of the other group is new to the constraint
    db.connect().unwrap().query("CREATE (:A {id: 4})").unwrap();
}

#[test]
fn a_label_shared_by_two_id_groups_keeps_a_plain_index() {
    let dir = tempfile::tempdir().unwrap();
    // ids are unique per group: both groups may hold id 1
    let x = write(dir.path(), "x.csv", "id:ID(GX),name\n1,ada\n");
    let y = write(dir.path(), "y.csv", "id:ID(GY),name\n1,bob\n");
    let db_path = dir.path().join("store");
    let report = run(&opts(
        &db_path,
        &[format!("Person={x}"), format!("Person={y}")],
        &[],
    ))
    .unwrap();
    assert!(report.constraints.is_empty());
    assert_eq!(report.indexes, vec![":Person(id)".to_string()]);
    let db = open_store(&db_path);
    assert_eq!(count(&db, "MATCH (p:Person {id: 1}) RETURN count(p)"), 2);
    assert_eq!(range_indexes_on(&db, "Person"), 1);
    assert_eq!(count(&db, "SHOW CONSTRAINTS YIELD name RETURN count(*)"), 0);
}

#[test]
fn check_reports_the_constraints_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let people = write(dir.path(), "people.csv", "id:ID(Person),name\n1,ada\n");
    let db_path = dir.path().join("store");
    let report = run(&Options {
        check: true,
        ..opts(&db_path, &[format!("Person={people}")], &[])
    })
    .unwrap();
    assert_eq!(report.constraints, vec![":Person(id)".to_string()]);
    assert!(!db_path.exists());
    assert_eq!(report.to_json(None)["constraints"][0], ":Person(id)");
}

#[test]
fn a_skipped_duplicate_row_leaves_the_constraint_satisfied() {
    let dir = tempfile::tempdir().unwrap();
    let people = write(
        dir.path(),
        "people.csv",
        "id:ID(Person),name\n1,ada\n1,again\n2,bob\n",
    );
    let db_path = dir.path().join("store");
    let report = run(&Options {
        on_error: OnError::Skip,
        ..opts(&db_path, &[format!("Person={people}")], &[])
    })
    .unwrap();
    assert_eq!(report.rejected_total, 1);
    let db = open_store(&db_path);
    assert_eq!(count(&db, "MATCH (p:Person) RETURN count(p)"), 2);
    assert_eq!(text(&db, "MATCH (p:Person {id: 1}) RETURN p.name"), "ada");
    assert!(refused(&db, "CREATE (:Person {id: 2})"));
}

#[test]
fn under_graph_type_the_key_and_the_extra_labels_constraint_coexist() {
    let dir = tempfile::tempdir().unwrap();
    let people = write(dir.path(), "people.csv", "id:ID(G),name\n1,ada\n2,bob\n");
    let db_path = dir.path().join("store");
    run(&Options {
        graph_type: true,
        ..opts(&db_path, &[format!("A:B={people}")], &[])
    })
    .unwrap();
    let db = open_store(&db_path);
    assert_eq!(range_indexes_on(&db, "A"), 1);
    assert_eq!(range_indexes_on(&db, "B"), 1);
    assert!(refused(&db, "CREATE (:A {id: 1})"));
    assert!(refused(&db, "CREATE (:B:C {id: 2})"));
}

#[test]
fn a_per_row_label_from_another_group_keeps_the_index_plain() {
    let dir = tempfile::tempdir().unwrap();
    // group Person has ids 1 and 2; group Staff carries id 1 too and puts
    // its row into Person by a per-row :LABEL, so Person.id repeats
    let person = write(dir.path(), "p.csv", "id:ID(GP),name\n1,ada\n2,bob\n");
    let staff = write(dir.path(), "s.csv", "id:ID(GS),:LABEL\n1,Person\n");
    let db_path = dir.path().join("store");
    let report = run(&opts(
        &db_path,
        &[format!("Person={person}"), format!("Staff={staff}")],
        &[],
    ))
    .unwrap();
    assert!(report.constraints.iter().all(|c| c != ":Person(id)"));
    let db = open_store(&db_path);
    assert_eq!(count(&db, "MATCH (p:Person {id: 1}) RETURN count(p)"), 2);
}

#[test]
fn an_ordinary_property_of_the_id_name_on_another_group_keeps_the_index_plain() {
    let dir = tempfile::tempdir().unwrap();
    let a = write(dir.path(), "a.csv", "id:ID(GA),name\n1,ada\n");
    let b = write(dir.path(), "b.csv", "bid:ID(GB),id:int\n7,1\n");
    let db_path = dir.path().join("store");
    let report = run(&opts(
        &db_path,
        &[format!("Person={a}"), format!("Person={b}")],
        &[],
    ))
    .unwrap();
    assert!(report.constraints.iter().all(|c| c != ":Person(id)"));
    let db = open_store(&db_path);
    assert_eq!(count(&db, "MATCH (p:Person {id: 1}) RETURN count(p)"), 2);
}

#[test]
fn a_tag_naming_a_label_twice_still_gets_its_constraint() {
    let dir = tempfile::tempdir().unwrap();
    let people = write(
        dir.path(),
        "people.csv",
        "id:ID(Person),name\n1,ada\n2,bob\n",
    );
    let db_path = dir.path().join("store");
    let report = run(&opts(&db_path, &[format!("Person:Person={people}")], &[])).unwrap();
    assert_eq!(report.constraints, vec![":Person(id)".to_string()]);
}

#[test]
fn a_second_column_under_the_id_name_keeps_the_index_plain() {
    let dir = tempfile::tempdir().unwrap();
    let people = write(dir.path(), "people.csv", "id:ID(Person),id:int\n1,7\n2,7\n");
    let db_path = dir.path().join("store");
    let report = run(&opts(&db_path, &[format!("Person={people}")], &[])).unwrap();
    assert!(report.constraints.is_empty());
    assert_eq!(report.indexes, vec![":Person(id)".to_string()]);
}
