//! `relate import` — remote.

use std::fs;

use relate::Database;
use relate_import::{run, ImportError};

use crate::support::*;

#[test]
fn http_csv_and_parquet_stream_in_and_a_404_is_a_validation_error() {
    let dir = tempfile::tempdir().unwrap();
    let (people, knows) = parquet_fixture(dir.path());
    let base = serve(vec![
        (
            "/People.csv".to_string(),
            b"id:ID(Person),name\n1,ada\n2,bob\n".to_vec(),
        ),
        ("/knows.parquet".to_string(), fs::read(&knows).unwrap()),
        ("/people.parquet".to_string(), fs::read(&people).unwrap()),
    ]);

    let csv_store = dir.path().join("csv-store");
    let report = run(&opts(
        &csv_store,
        &[format!("Person={base}/People.csv")],
        &[],
    ))
    .unwrap();
    assert_eq!(report.nodes, 2);

    let pq_store = dir.path().join("pq-store");
    let report = run(&opts(
        &pq_store,
        &[format!("Person={base}/people.parquet")],
        &[format!("KNOWS={base}/knows.parquet")],
    ))
    .unwrap();
    assert_eq!((report.nodes, report.relationships), (3, 2));

    let missing = dir.path().join("missing-store");
    let err = run(&opts(&missing, &[format!("Person={base}/nope.csv")], &[])).unwrap_err();
    match err {
        ImportError::Validation { message, .. } => {
            assert!(message.contains("HTTP 404"), "{message}")
        }
        other => panic!("expected a validation error, got {other:?}"),
    }
    assert!(!missing.exists());
}

#[test]
fn a_mapped_parquet_object_behind_a_presigned_style_url_imports() {
    let dir = tempfile::tempdir().unwrap();
    let (tags, _) = plain_parquet(dir.path());
    // the server matches the request target exactly, query string included
    let query = "?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Signature=ab%2Fc%3D%3D&X-Amz-Expires=60";
    let target = format!("/tags.parquet{query}");
    let base = serve(vec![(target.clone(), fs::read(&tags).unwrap())]);
    let db_path = dir.path().join("store");
    let spec = format!("Tag={{tagId:ID(Tag)=Id; name=TagName}},{base}{target}");
    let report = run(&opts(&db_path, &[spec], &[])).unwrap();
    assert_eq!(report.nodes, 3);
    let db = Database::open(db_path.to_str().unwrap()).unwrap();
    assert_eq!(text(&db, "MATCH (t:Tag {tagId: 30}) RETURN t.name"), "zig");
    // a tampered signature is a different target: the server answers 404
    let bad = format!("Tag={{tagId:ID(Tag)=Id}},{base}/tags.parquet?X-Amz-Signature=nope");
    let err = run(&opts(&dir.path().join("bad"), &[bad], &[])).unwrap_err();
    assert!(
        matches!(&err, ImportError::Validation { message, .. } if message.contains("HTTP 404")),
        "{err:?}"
    );
}
