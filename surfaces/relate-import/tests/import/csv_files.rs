//! `relate import` — csv files.

use relate::{Database, Value};
use relate_import::{run, ImportError, OnError};

use crate::support::*;

#[test]
fn lsqb_shaped_pipe_files_import_and_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let city = write(dir.path(), "City.csv", "id:ID(City)\n111\n112\n");
    let country = write(dir.path(), "Country.csv", "id:ID(Country)\n0\n1\n");
    let part = write(
        dir.path(),
        "City_isPartOf_Country.csv",
        ":START_ID(City)|:END_ID(Country)\n111|0\n112|1\n",
    );
    let db_path = dir.path().join("store");
    let report = run(&opts(
        &db_path,
        &[format!("City={city}"), format!("Country={country}")],
        &[format!("isPartOf={part}")],
    ))
    .unwrap();
    assert_eq!((report.nodes, report.relationships), (4, 2));
    assert_eq!(report.nodes_by_label["City"], 2);
    assert_eq!(report.relationships_by_type["isPartOf"], 2);

    let db = Database::open(db_path.to_str().unwrap()).unwrap();
    assert_eq!(count(&db, "MATCH (n) RETURN count(n)"), 4);
    assert_eq!(
        count(
            &db,
            "MATCH (:City)-[r:isPartOf]->(:Country) RETURN count(r)"
        ),
        2
    );
    assert_eq!(count(&db, "MATCH (c:City {id: 112}) RETURN c.id"), 112);
    let mut c = db.connect().unwrap();
    let rows = c
        .query("SHOW INDEXES YIELD labelsOrTypes RETURN count(*)")
        .unwrap()
        .rows;
    assert!(matches!(rows[0][0], Value::Int(n) if n >= 2));
    // The store opens with a clean WAL: the first write commits normally.
    c.query("CREATE (:City {id: 999})").unwrap();
    assert_eq!(count(&db, "MATCH (n:City) RETURN count(n)"), 3);
}

/// The index an import builds on each id column is a real index: the planner
/// seeks it, SHOW INDEXES renders the uniqueness constraint that owns it
/// (ADR-0940), and the first write after the import maintains it.
#[test]
fn the_import_made_id_index_serves_lookups() {
    let dir = tempfile::tempdir().unwrap();
    let people = write(
        dir.path(),
        "people.csv",
        "id:ID(Person),name\n1,ada\n2,bob\n3,cy\n",
    );
    let db_path = dir.path().join("store");
    run(&opts(&db_path, &[format!("Person={people}")], &[])).unwrap();
    let db = Database::open(db_path.to_str().unwrap()).unwrap();
    let mut c = db.connect().unwrap();
    let plan = c
        .query("EXPLAIN MATCH (n:Person {id: 2}) RETURN n.name")
        .unwrap();
    let root = plan.plan_root().expect("EXPLAIN carries the plan tree");
    assert!(has_operator(root, "NodeIndexSeek"), "{root:?}");
    assert!(
        !plan
            .notifications()
            .iter()
            .any(|n| n.kind() == relate::NotificationKind::MissingIndex),
        "{:?}",
        plan.notifications()
    );
    assert_eq!(
        text(
            &db,
            "SHOW INDEXES YIELD name, createStatement WHERE name = 'import_Person_id' RETURN createStatement"
        ),
        "CREATE CONSTRAINT `import_Person_id` FOR (n:`Person`) REQUIRE (n.`id`) IS UNIQUE"
    );
    c.query("CREATE (:Person {id: 4, name: 'dee'})").unwrap();
    assert_eq!(count(&db, "MATCH (p:Person {id: 4}) RETURN count(p)"), 1);
    assert_eq!(count(&db, "MATCH (p:Person {id: 2}) RETURN count(p)"), 1);
}

#[test]
fn typed_properties_arrays_and_headerless_snap_files() {
    let dir = tempfile::tempdir().unwrap();
    let people = write(
        dir.path(),
        "people.csv",
        "pid:ID(P),name:string,age:int,score:float,ok:boolean,tags:string[]\n1,Ann,30,1.5,true,a;b\n2,Bo,,2.5,false,\n",
    );
    let nodes = write(dir.path(), "snap-nodes.tsv", "0\n1\n2\n");
    let edges = write(dir.path(), "snap-edges.tsv", "0\t1\n1\t2\n");
    let db_path = dir.path().join("store");
    let report = run(&opts(
        &db_path,
        &[format!("Person={people}"), format!("N={nodes}")],
        &[format!("E={edges}")],
    ))
    .unwrap();
    assert_eq!(report.nodes, 5);
    let db = Database::open(db_path.to_str().unwrap()).unwrap();
    assert_eq!(
        count(&db, "MATCH (p:Person {name: 'Ann'}) RETURN p.age"),
        30
    );
    assert_eq!(
        count(&db, "MATCH (p:Person {name: 'Ann'}) RETURN size(p.tags)"),
        2
    );
    assert_eq!(
        count(&db, "MATCH (p:Person {name: 'Bo'}) RETURN count(p.age)"),
        0
    );
    assert_eq!(count(&db, "MATCH (:N)-[:E]->(:N) RETURN count(*)"), 2);
}

#[test]
fn bad_rows_fail_or_skip_with_file_and_line() {
    let dir = tempfile::tempdir().unwrap();
    let nodes = write(dir.path(), "n.csv", "id:ID(A)\n1\n1\n2\n");
    let rels = write(dir.path(), "r.csv", ":START_ID(A),:END_ID(A)\n1,2\n1,99\n");
    let db_path = dir.path().join("store");
    let err = run(&opts(&db_path, &[format!("A={nodes}")], &[])).unwrap_err();
    match &err {
        ImportError::Validation { location, message } => {
            assert_eq!(location.line, Some(3));
            assert!(message.contains("duplicate id") && message.contains("--on-error skip"));
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(err, ImportError::Validation { .. }), "{err:?}");
    assert!(!db_path.exists(), "a failed run leaves no store");

    let mut o = opts(&db_path, &[format!("A={nodes}")], &[format!("R={rels}")]);
    o.on_error = OnError::Skip;
    let report = run(&o).unwrap();
    assert_eq!(
        (report.nodes, report.relationships, report.rejected_total),
        (2, 1, 2)
    );
    assert_eq!(report.rejected[1].line, 3);
    assert!(report.rejected[1].reason.contains("no node with id 99"));
}

#[test]
fn an_existing_target_is_a_conflict_and_check_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let nodes = write(dir.path(), "n.csv", "id:ID(A)\n1\n");
    let db_path = dir.path().join("store");
    let mut o = opts(&db_path, &[format!("A={nodes}")], &[]);
    o.check = true;
    let report = run(&o).unwrap();
    assert!(report.check && report.nodes == 1 && !db_path.exists());
    assert_eq!(report.schema[0].columns[0].0, "id:ID(A)");
    o.check = false;
    run(&o).unwrap();
    let err = run(&o).unwrap_err();
    assert!(matches!(err, ImportError::Conflict(_)), "{err:?}");
}

#[test]
fn a_relationship_header_naming_an_undeclared_id_group_is_one_structural_error() {
    let dir = tempfile::tempdir().unwrap();
    let a = write(dir.path(), "A.csv", "id:ID(A)\n1\n2\n");
    let r = write(dir.path(), "R.csv", ":START_ID(A)|:END_ID(Typo)\n1|2\n");
    let db_path = dir.path().join("store");
    let err = run(&opts(&db_path, &[format!("A={a}")], &[format!("R={r}")])).unwrap_err();
    match err {
        ImportError::Validation { message, .. } => {
            assert!(
                message.contains("'Typo'") && message.contains("declared: A"),
                "{message}"
            );
        }
        other => panic!("expected a validation error, got {other:?}"),
    }
    assert!(!db_path.exists(), "a failed import leaves no store");
}

#[test]
fn uppercase_booleans_infer_as_boolean() {
    let dir = tempfile::tempdir().unwrap();
    let f = write(dir.path(), "F.csv", "id:ID(F),ok\n1,TRUE\n2,FALSE\n");
    let db_path = dir.path().join("a");
    let report = run(&opts(&db_path, &[format!("F={f}")], &[])).unwrap();
    assert_eq!(report.schema[0].columns[1].1, "boolean");
}

#[test]
fn null_text_is_a_null_in_typed_and_untyped_columns() {
    let dir = tempfile::tempdir().unwrap();
    let f = write(
        dir.path(),
        "P.csv",
        "id:ID(P)|age:int|nick\n1|null|null\n2|7|bo\n",
    );
    let db_path = dir.path().join("store");
    let mut o = opts(&db_path, &[format!("P={f}")], &[]);
    o.null = Some("null".into());
    let report = run(&o).unwrap();
    assert_eq!(report.nodes, 2);
    let db = Database::open(db_path.to_str().unwrap()).unwrap();
    assert_eq!(
        count(&db, "MATCH (p:P) WHERE p.age IS NULL RETURN count(p)"),
        1
    );
    assert_eq!(
        count(&db, "MATCH (p:P) WHERE p.nick IS NULL RETURN count(p)"),
        1
    );
    // without --null the literal is not a null: the :int column rejects it
    let err = run(&opts(&dir.path().join("s2"), &[format!("P={f}")], &[])).unwrap_err();
    assert!(matches!(err, ImportError::Validation { .. }), "{err:?}");
}

#[test]
fn a_missing_literal_path_is_a_usage_error() {
    let dir = tempfile::tempdir().unwrap();
    let err = run(&opts(
        &dir.path().join("store"),
        &[format!("P={}", dir.path().join("nope.csv").display())],
        &[],
    ))
    .unwrap_err();
    assert!(matches!(err, ImportError::Usage(_)), "{err:?}");
}

#[test]
fn a_type_column_in_a_node_file_is_refused_not_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let f = write(dir.path(), "N.csv", "id:ID(N),:TYPE\n1,KNOWS\n");
    let err = run(&opts(&dir.path().join("store"), &[format!("N={f}")], &[])).unwrap_err();
    assert!(
        matches!(&err, ImportError::Validation { message, .. } if message.contains(":TYPE column in a relationship file")),
        "{err:?}"
    );
}

#[test]
fn a_later_csv_file_with_a_different_header_is_refused_not_read_as_data() {
    let dir = tempfile::tempdir().unwrap();
    let a = write(dir.path(), "a.csv", "id:ID(P),name\n1,ann\n");
    let b = write(dir.path(), "b.csv", "id:ID(P),nick\n2,bo\n");
    let err = run(&opts(
        &dir.path().join("store"),
        &[format!("P={a},{b}")],
        &[],
    ))
    .unwrap_err();
    assert!(
        matches!(&err, ImportError::Validation { message, .. } if message.contains("differs from the group's")),
        "{err:?}"
    );
}

#[test]
fn empty_and_header_only_files_preceding_data_files_import_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let empty = write(dir.path(), "0.csv", "");
    let header = write(dir.path(), "1.csv", "id:ID(P),score\n");
    let data = write(dir.path(), "2.csv", "1,10\n2,2.5\n");
    let more = write(dir.path(), "3.csv", "id:ID(P),score\n3,4\n");
    let db_path = dir.path().join("store");
    let report = run(&opts(
        &db_path,
        &[format!("P={empty},{header},{data},{more}")],
        &[],
    ))
    .unwrap();
    assert_eq!(report.nodes, 3);
    assert_eq!(report.schema[0].columns[1].1, "float");
    let db = Database::open(db_path.to_str().unwrap()).unwrap();
    assert_eq!(count(&db, "MATCH (p:P) RETURN count(p)"), 3);

    let err = run(&opts(
        &dir.path().join("empty_store"),
        &[format!("P={empty},{header}")],
        &[],
    ))
    .unwrap_err();
    assert!(
        matches!(&err, ImportError::Validation { message, .. } if message.contains("no data rows")),
        "{err:?}"
    );
}

#[test]
fn report_schema_preserves_role_and_ignore_header_cells() {
    let dir = tempfile::tempdir().unwrap();
    let nodes = write(
        dir.path(),
        "nodes.csv",
        "id:ID(P),:LABEL,:IGNORE,name\n1,Extra,skip,ada\n",
    );
    let rels = write(
        dir.path(),
        "rels.csv",
        ":START_ID(P),:END_ID(P),:TYPE,:IGNORE\n1,1,KNOWS,drop\n",
    );
    let mut o = opts(
        &dir.path().join("store"),
        &[format!("P={nodes}")],
        &[format!("={rels}")],
    );
    o.check = true;
    let report = run(&o).unwrap();
    assert_eq!(
        report.schema[0].columns,
        vec![
            ("id:ID(P)".to_string(), "int".to_string()),
            (":LABEL".to_string(), "string".to_string()),
            (":IGNORE".to_string(), "string".to_string()),
            ("name".to_string(), "string".to_string()),
        ]
    );
    assert_eq!(
        report.schema[1].columns,
        vec![
            (":START_ID(P)".to_string(), "int".to_string()),
            (":END_ID(P)".to_string(), "int".to_string()),
            (":TYPE".to_string(), "string".to_string()),
            (":IGNORE".to_string(), "string".to_string()),
        ]
    );
}

/// Whether any operator in the plan tree is `operator`.
fn has_operator(node: &relate::PlanNode, operator: &str) -> bool {
    node.operator == operator || node.children.iter().any(|c| has_operator(c, operator))
}
