//! `relate import` — point columns (ADR-0972).

use relate::{Database, Value};
use relate_import::{run, ImportError, OnError};

use crate::support::*;

/// Points import in one pass, a header default and a cell CRS compose, and
/// the result is index-ready: a `POINT` index builds over it and answers the
/// bbox and radius predicates, exactly as for `SET` points.
#[test]
fn csv_point_columns_import_as_points_and_a_point_index_seeks_them() {
    let dir = tempfile::tempdir().unwrap();
    let f = write(
        dir.path(),
        "p.csv",
        "id:ID(P),\"loc:point\",\"geo:point{crs:wgs-84}\",\"track:point[]\"\n\
         near,\"{x: 1.0, y: 1.0}\",\"{longitude: 12.5, latitude: 55.5}\",\"{x: 1, y: 1}; {x: 2, y: 2, z: 3}\"\n\
         far,\"{x: 9.0, y: 9.0}\",\"{longitude: 1, latitude: 2, crs: 'wgs-84'}\",\n\
         none,,,\n",
    );
    let db_path = dir.path().join("store");
    run(&opts(&db_path, &[format!("P={f}")], &[])).unwrap();
    let db = Database::open(db_path.to_str().unwrap()).unwrap();
    assert_eq!(
        count(&db, "MATCH (p:P) WHERE p.loc IS NULL RETURN count(p)"),
        1
    );
    assert_eq!(
        text(&db, "MATCH (p:P {id: 'near'}) RETURN valueType(p.geo)"),
        "POINT NOT NULL"
    );
    assert_eq!(
        count(&db, "MATCH (p:P {id: 'near'}) RETURN p.geo.srid"),
        4326
    );
    assert_eq!(
        count(&db, "MATCH (p:P {id: 'near'}) RETURN size(p.track)"),
        2
    );
    assert_eq!(
        count(&db, "MATCH (p:P {id: 'near'}) RETURN p.track[1].srid"),
        9157
    );

    let mut c = db.connect().unwrap();
    c.query("CREATE POINT INDEX locIndex FOR (n:P) ON (n.loc)")
        .unwrap();
    let bbox = c
        .query(
            "MATCH (n:P) WHERE point.withinBBox(n.loc, point({x: 0, y: 0}), point({x: 2, y: 2})) \
             RETURN n.id AS id",
        )
        .unwrap();
    assert_eq!(bbox.rows, vec![vec![Value::String("near".into())]]);
    let radius = c
        .query(
            "MATCH (n:P) WHERE point.distance(n.loc, point({x: 0, y: 0})) < 2.0 \
             RETURN n.id AS id",
        )
        .unwrap();
    assert_eq!(radius.rows, vec![vec![Value::String("near".into())]]);
}

#[test]
fn a_bad_point_cell_fails_with_column_file_line_and_text_or_is_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let f = write(
        dir.path(),
        "p.csv",
        "id:ID(P),\"loc:point{crs:wgs-84}\"\n\
         1,\"{longitude: 1, latitude: 2}\"\n\
         2,\"{longitude: 1, latitude: 91}\"\n\
         3,POINT(1 2)\n",
    );
    let db_path = dir.path().join("store");
    let err = run(&opts(&db_path, &[format!("P={f}")], &[])).unwrap_err();
    let ImportError::Validation { location, message } = &err else {
        panic!("{err:?}");
    };
    assert_eq!(location.line, Some(3));
    assert!(message.contains("column 'loc'"), "{message}");
    assert!(
        message.contains("'{longitude: 1, latitude: 91}'") && message.contains("latitude"),
        "{message}"
    );
    assert!(!db_path.exists(), "a failed run leaves no store");

    let mut o = opts(&db_path, &[format!("P={f}")], &[]);
    o.on_error = OnError::Skip;
    let report = run(&o).unwrap();
    assert_eq!((report.nodes, report.rejected_total), (1, 2));
    assert_eq!(report.rejected[0].line, 3);
    assert!(report.rejected[1].reason.contains("POINT(1 2)"));
}

#[test]
fn an_untyped_point_looking_column_stays_a_string() {
    let dir = tempfile::tempdir().unwrap();
    let f = write(dir.path(), "p.csv", "id:ID(P),loc\n1,\"{x: 1, y: 2}\"\n");
    let db_path = dir.path().join("store");
    run(&opts(&db_path, &[format!("P={f}")], &[])).unwrap();
    let db = Database::open(db_path.to_str().unwrap()).unwrap();
    assert_eq!(
        text(&db, "MATCH (p:P) RETURN valueType(p.loc)"),
        "STRING NOT NULL"
    );
}
