//! `relate import` — temporal.

use relate::Database;
use relate_import::{run, ImportError};

use crate::support::*;

#[test]
fn parquet_timestamps_and_dates_import_as_temporal_values_or_strings() {
    use arrow_array::{
        ArrayRef, Date32Array, Int64Array, TimestampMicrosecondArray, TimestampMillisecondArray,
    };
    use std::sync::Arc;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("posts.parquet");
    write_parquet(
        &path,
        vec![
            ("Id", Arc::new(Int64Array::from(vec![1, 2])) as ArrayRef),
            (
                "Created",
                // 2020-01-02T03:04:05Z, one row null
                Arc::new(
                    TimestampMicrosecondArray::from(vec![Some(1_577_934_245_000_000), None])
                        .with_timezone("UTC"),
                ) as ArrayRef,
            ),
            (
                "Wall",
                Arc::new(TimestampMillisecondArray::from(vec![
                    Some(1_577_934_245_000),
                    Some(0),
                ])) as ArrayRef,
            ),
            (
                "Day",
                Arc::new(Date32Array::from(vec![Some(18_262), Some(0)])) as ArrayRef,
            ),
        ],
    );
    let file = path.to_string_lossy();
    let db_path = dir.path().join("store");
    run(&opts(
        &db_path,
        &[format!(
            "Post={{id:ID(Post)=Id; created=Created; wall=Wall; day=Day; text:string=Created}},{file}"
        )],
        &[],
    ))
    .unwrap();
    let db = Database::open(db_path.to_str().unwrap()).unwrap();
    assert_eq!(
        count(
            &db,
            "MATCH (p:Post {id: 1}) WHERE p.created = datetime('2020-01-02T03:04:05Z') \
             AND p.wall = localdatetime('2020-01-02T03:04:05') AND p.day = date('2020-01-01') \
             RETURN count(p)"
        ),
        1
    );
    // a timestamp read as text is its ISO form; a null stays absent
    assert_eq!(
        count(
            &db,
            "MATCH (p:Post {id: 1}) WHERE p.text STARTS WITH '2020-01-02T03:04:05' RETURN count(p)"
        ),
        1
    );
    assert_eq!(
        count(
            &db,
            "MATCH (p:Post {id: 2}) WHERE p.created IS NULL RETURN count(p)"
        ),
        1
    );
}

#[test]
fn csv_temporal_columns_keep_their_offset_and_refuse_unstorable_forms() {
    let dir = tempfile::tempdir().unwrap();
    let f = write(
        dir.path(),
        "e.csv",
        "id:ID(E),at:datetime,day:date,local:localdatetime\n\
         1,2020-01-02T03:04:05+02:00,2020-01-02,2020-01-02T03:04:05\n\
         2,2020-01-02T03:04:05Z,2021-05-06,\n",
    );
    let db_path = dir.path().join("store");
    run(&opts(&db_path, &[format!("E={f}")], &[])).unwrap();
    let db = Database::open(db_path.to_str().unwrap()).unwrap();
    assert_eq!(
        count(
            &db,
            "MATCH (e:E {id: 1}) WHERE e.at = datetime('2020-01-02T03:04:05+02:00') \
             AND e.at.offset = '+02:00' AND e.day = date('2020-01-02') RETURN count(e)"
        ),
        1
    );
    assert_eq!(
        count(
            &db,
            "MATCH (e:E {id: 2}) WHERE e.at = datetime('2020-01-02T03:04:05Z') \
             AND e.local IS NULL RETURN count(e)"
        ),
        1
    );
    for (n, bad) in [
        ("zone", "2020-01-02T03:04:05[Europe/Berlin]"),
        ("far", "+999999999-01-01T00:00:00Z"),
    ] {
        let f = write(
            dir.path(),
            &format!("{n}.csv"),
            &format!("id:ID(Z),at:datetime\n1,{bad}\n"),
        );
        let err = run(&opts(&dir.path().join(n), &[format!("Z={f}")], &[])).unwrap_err();
        assert!(
            matches!(&err, ImportError::Validation { message, .. } if message.contains("not importable")),
            "{n}: {err:?}"
        );
    }
}
