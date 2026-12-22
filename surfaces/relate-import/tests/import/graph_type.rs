//! `relate import --graph-type` (ADR-0751).

use std::path::Path;

use relate::Database;
use relate_import::{run, ImportError, Options};

use crate::support::*;

fn typed(db: &Path, nodes: &[String], rels: &[String]) -> Options {
    Options {
        graph_type: true,
        ..opts(db, nodes, rels)
    }
}

fn people(dir: &Path) -> (String, String) {
    let people = write(
        dir,
        "people.csv",
        "id:ID(Person),name,age:int,born:date\n1,ada,36,1815-12-10\n2,bob,,1999-01-02\n3,cy,29,\n",
    );
    let knows = write(
        dir,
        "knows.csv",
        ":START_ID(Person),:END_ID(Person),since:int\n1,2,2001\n2,3,\n",
    );
    (people, knows)
}

#[test]
fn the_installed_type_names_keys_optional_properties_and_patterns() {
    let dir = tempfile::tempdir().unwrap();
    let (p, k) = people(dir.path());
    let db_path = dir.path().join("store");
    let report = run(&typed(
        &db_path,
        &[format!("Person={p}")],
        &[format!("KNOWS={k}")],
    ))
    .unwrap();

    let spec = report.graph_type.expect("the flag reports the type");
    assert_eq!(
        spec,
        "{ (:`Person` => {`id` :: INTEGER NOT NULL IS KEY, `age` :: INTEGER, `born` :: DATE, \
         `name` :: STRING}), (:`Person`)-[:`KNOWS` => {`since` :: INTEGER}]->(:`Person`) }"
    );
    let db = Database::open(db_path.to_str().unwrap()).unwrap();
    let shown = text(&db, "SHOW CURRENT GRAPH TYPE");
    for part in ["`id` :: INTEGER NOT NULL", "`age` :: INTEGER", "`KNOWS`"] {
        assert!(
            shown.contains(part),
            "{part} missing from the shown graph type"
        );
    }
    // the null cells (bob's age, cy's birthday, the second `since`) are absent
    // properties, and the data is all there
    assert_eq!(count(&db, "MATCH (p:Person) RETURN count(p)"), 3);
    assert_eq!(
        count(&db, "MATCH (p:Person) WHERE p.age IS NULL RETURN count(p)"),
        1
    );
}

#[test]
fn the_installed_type_is_enforced_afterwards() {
    let dir = tempfile::tempdir().unwrap();
    let (p, k) = people(dir.path());
    let db_path = dir.path().join("store");
    run(&typed(
        &db_path,
        &[format!("Person={p}")],
        &[format!("KNOWS={k}")],
    ))
    .unwrap();
    let db = Database::open(db_path.to_str().unwrap()).unwrap();

    assert!(
        refused(&db, "CREATE (:Person {id: 9, age: 'old'})"),
        "a mistyped value"
    );
    assert!(refused(&db, "CREATE (:Person {id: 1})"), "a duplicate key");
    assert!(
        refused(&db, "CREATE (:Person {name: 'no id'})"),
        "a missing key"
    );
    assert!(
        !refused(&db, "CREATE (:Person {id: 9})"),
        "an absent optional property"
    );
    assert_eq!(count(&db, "MATCH (p:Person) RETURN count(p)"), 4);
}

#[test]
fn the_imported_data_satisfies_the_derived_type_it_was_installed_without_checking() {
    let dir = tempfile::tempdir().unwrap();
    let (p, k) = people(dir.path());
    let db_path = dir.path().join("store");
    let report = run(&typed(
        &db_path,
        &[format!("Person={p}")],
        &[format!("KNOWS={k}")],
    ))
    .unwrap();

    // the same type, installed on the plain import through the validating path
    let plain = dir.path().join("plain");
    run(&opts(
        &plain,
        &[format!("Person={p}")],
        &[format!("KNOWS={k}")],
    ))
    .unwrap();
    let db = Database::open(plain.to_str().unwrap()).unwrap();
    let alter = format!(
        "ALTER CURRENT GRAPH TYPE SET {}",
        report.graph_type.unwrap()
    );
    db.connect()
        .unwrap()
        .query(&alter)
        .expect("every imported row conforms to the derived type");
}

#[test]
fn without_the_flag_no_type_is_installed() {
    let dir = tempfile::tempdir().unwrap();
    let (p, k) = people(dir.path());
    let db_path = dir.path().join("store");
    let report = run(&opts(
        &db_path,
        &[format!("Person={p}")],
        &[format!("KNOWS={k}")],
    ))
    .unwrap();
    assert_eq!(report.graph_type, None);
    assert!(report.to_json(None).get("graph_type").is_none());
    let db = Database::open(db_path.to_str().unwrap()).unwrap();
    // an untyped store: a property of any type is accepted (id 1 is taken, ADR-0940)
    assert!(!refused(&db, "CREATE (:Person {id: 99, age: 'old'})"));
}

#[test]
fn check_reports_the_type_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (p, k) = people(dir.path());
    let db_path = dir.path().join("store");
    let mut o = typed(&db_path, &[format!("Person={p}")], &[format!("KNOWS={k}")]);
    o.check = true;
    let report = run(&o).unwrap();
    assert!(report.graph_type.unwrap().contains("IS KEY"));
    assert!(!db_path.exists());
}

#[test]
fn a_relationship_type_column_gives_one_pattern_per_type_seen() {
    let dir = tempfile::tempdir().unwrap();
    let users = write(dir.path(), "u.csv", "uid:ID(User)\n1\n2\n");
    let posts = write(dir.path(), "p.csv", "pid:ID(Post)\n10\n");
    let rels = write(
        dir.path(),
        "r.csv",
        ":START_ID(User),:END_ID(Post),:TYPE\n1,10,ASKED\n2,10,LIKED\n",
    );
    let db_path = dir.path().join("store");
    let report = run(&typed(
        &db_path,
        &[format!("User={users}"), format!("Post={posts}")],
        &[format!("={rels}")],
    ))
    .unwrap();
    let spec = report.graph_type.unwrap();
    for pattern in [
        "(:`User`)-[:`ASKED` => {}]->(:`Post`)",
        "(:`User`)-[:`LIKED` => {}]->(:`Post`)",
    ] {
        assert!(spec.contains(pattern), "{pattern} missing from {spec}");
    }
    Database::open(db_path.to_str().unwrap()).unwrap();
}

#[test]
fn an_id_group_shared_by_two_labels_leaves_the_endpoint_unlabeled() {
    let dir = tempfile::tempdir().unwrap();
    let q = write(dir.path(), "q.csv", "uuid:ID(Post)\n1\n");
    let a = write(dir.path(), "a.csv", "uuid:ID(Post)\n2\n");
    let u = write(dir.path(), "u.csv", "uid:ID(User)\n7\n");
    let rels = write(
        dir.path(),
        "r.csv",
        ":START_ID(User),:END_ID(Post)\n7,1\n7,2\n",
    );
    let db_path = dir.path().join("store");
    let report = run(&typed(
        &db_path,
        &[
            format!("Question={q}"),
            format!("Answer={a}"),
            format!("User={u}"),
        ],
        &[format!("WROTE={rels}")],
    ))
    .unwrap();
    let spec = report.graph_type.unwrap();
    assert!(spec.contains("(:`User`)-[:`WROTE` => {}]->()"), "{spec}");
    Database::open(db_path.to_str().unwrap()).unwrap();
}

#[test]
fn list_vector_and_temporal_columns_get_their_type_names() {
    let dir = tempfile::tempdir().unwrap();
    let f = write(
        dir.path(),
        "n.csv",
        "id:ID(N),tags:string[],\"emb:vector{coordinateType:float,dimensions:2}\",at:datetime,wall:localdatetime,x:float,ok:boolean\n\
         1,a;b,1.0;2.0,2020-01-02T03:04:05Z,2020-01-02T03:04:05,1.5,true\n",
    );
    let db_path = dir.path().join("store");
    let report = run(&typed(&db_path, &[format!("N={f}")], &[])).unwrap();
    let spec = report.graph_type.unwrap();
    for part in [
        "`tags` :: LIST<STRING NOT NULL>",
        "`emb` :: VECTOR<FLOAT32>(2)",
        "`at` :: ZONED DATETIME",
        "`wall` :: LOCAL DATETIME",
        "`x` :: FLOAT",
        "`ok` :: BOOLEAN",
    ] {
        assert!(spec.contains(part), "{part} missing from {spec}");
    }
    let db = Database::open(db_path.to_str().unwrap()).unwrap();
    assert_eq!(count(&db, "MATCH (n:N) RETURN count(n)"), 1);
}

/// An undeclared vector header derives the kind it is stored under: FLOAT16
/// (ADR-0772/0821), and the installed graph type opens.
#[test]
fn an_undeclared_vector_column_gets_the_default_kind_in_the_graph_type() {
    let dir = tempfile::tempdir().unwrap();
    let f = write(
        dir.path(),
        "n.csv",
        "id:ID(N),\"emb:vector{dimensions:2}\"\n1,1.0;2.0\n",
    );
    let db_path = dir.path().join("store");
    let report = run(&typed(&db_path, &[format!("N={f}")], &[])).unwrap();
    let spec = report.graph_type.unwrap();
    assert!(spec.contains("`emb` :: VECTOR<FLOAT16>(2)"), "{spec}");
    let db = Database::open(db_path.to_str().unwrap()).unwrap();
    assert_eq!(count(&db, "MATCH (n:N) RETURN count(n)"), 1);
}

#[test]
fn a_label_with_two_property_types_is_an_error_naming_both_files() {
    let dir = tempfile::tempdir().unwrap();
    let a = write(dir.path(), "a.csv", "id:ID(P),v:int\n1,5\n");
    let b = write(dir.path(), "b.csv", "id:ID(P),v:string\n2,x\n");
    let err = run(&typed(
        &dir.path().join("store"),
        &[format!("L={a}"), format!("L={b}")],
        &[],
    ))
    .unwrap_err();
    let ImportError::Validation { message, location } = &err else {
        panic!("{err:?}")
    };
    assert!(location.file.ends_with("b.csv"), "{location}");
    assert!(
        message.contains("a.csv") && message.contains("'v'"),
        "{message}"
    );
    assert!(!dir.path().join("store").exists());
}

#[test]
fn a_label_with_two_id_groups_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let a = write(dir.path(), "a.csv", "id:ID(A)\n1\n");
    let b = write(dir.path(), "b.csv", "id:ID(B)\n1\n");
    let err = run(&typed(
        &dir.path().join("store"),
        &[format!("L={a}"), format!("L={b}")],
        &[],
    ))
    .unwrap_err();
    assert!(matches!(err, ImportError::Validation { .. }), "{err:?}");
}

#[test]
fn a_typed_label_carried_beyond_its_own_group_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let a = write(dir.path(), "a.csv", "id:ID(A)\n1\n");
    // the second group adds label A to its nodes through a :LABEL column
    let b = write(dir.path(), "b.csv", "id:ID(B),:LABEL\n1,A\n");
    let err = run(&typed(
        &dir.path().join("store"),
        &[format!("A={a}"), format!("B={b}")],
        &[],
    ))
    .unwrap_err();
    let ImportError::Validation { message, .. } = &err else {
        panic!("{err:?}")
    };
    assert!(
        message.contains("label 'A'") && message.contains("LABEL"),
        "{message}"
    );
}

#[test]
fn a_label_named_twice_is_one_label() {
    let dir = tempfile::tempdir().unwrap();
    // the tag repeats a label and a :LABEL value repeats the tag's own
    let f = write(dir.path(), "n.csv", "id:ID(N),:LABEL\n1,N\n2,\n");
    let db_path = dir.path().join("store");
    let report = run(&typed(&db_path, &[format!("N:N={f}")], &[])).unwrap();
    assert_eq!(report.nodes_by_label["N"], 2);
    assert!(report.graph_type.unwrap().contains("(:`N` =>"));
    let db = Database::open(db_path.to_str().unwrap()).unwrap();
    assert_eq!(count(&db, "MATCH (n:N) RETURN count(n)"), 2);
}

#[test]
fn a_node_group_without_a_label_keeps_its_id_groups_endpoint_unlabeled() {
    let dir = tempfile::tempdir().unwrap();
    let q = write(dir.path(), "q.csv", "uuid:ID(Post)\n1\n");
    // no label in the tag: these nodes share the id group but are not typed
    let plain = write(dir.path(), "p.csv", "uuid:ID(Post),:LABEL\n2,Plain\n");
    let u = write(dir.path(), "u.csv", "uid:ID(User)\n7\n");
    let rels = write(
        dir.path(),
        "r.csv",
        ":START_ID(User),:END_ID(Post)\n7,1\n7,2\n",
    );
    let report = run(&typed(
        &dir.path().join("store"),
        &[
            format!("Question={q}"),
            format!("={plain}"),
            format!("User={u}"),
        ],
        &[format!("WROTE={rels}")],
    ))
    .unwrap();
    let spec = report.graph_type.unwrap();
    assert!(spec.contains("(:`User`)-[:`WROTE` => {}]->()"), "{spec}");
}

/// Point columns derive `POINT` and `LIST<POINT NOT NULL>`, and the installed
/// graph type opens and holds the imported points.
#[test]
fn point_columns_get_their_graph_type_names() {
    let dir = tempfile::tempdir().unwrap();
    let f = write(
        dir.path(),
        "n.csv",
        "id:ID(N),\"loc:point\",\"geo:point{crs:wgs-84}\",\"track:point[]\"\n\
         1,\"{x: 1, y: 2}\",\"{longitude: 1, latitude: 2}\",\"{x: 1, y: 2};{x: 3, y: 4}\"\n",
    );
    let db_path = dir.path().join("store");
    let report = run(&typed(&db_path, &[format!("N={f}")], &[])).unwrap();
    let spec = report.graph_type.unwrap();
    for part in [
        "`loc` :: POINT",
        "`geo` :: POINT",
        "`track` :: LIST<POINT NOT NULL>",
    ] {
        assert!(spec.contains(part), "{part} missing from {spec}");
    }
    let db = Database::open(db_path.to_str().unwrap()).unwrap();
    assert_eq!(count(&db, "MATCH (n:N) RETURN count(n)"), 1);
}
