//! `relate import` — parquet files.

use relate::Database;
use relate_import::{run, ImportError};

use crate::support::*;

/// Every writer in the wild picks its own codec (polars: zstd, pyarrow and
/// DuckDB: snappy); each codec's files import to the same store, with typed
/// columns, and the uncompressed case is the plain typed-columns import.
#[test]
fn parquet_files_import_with_typed_columns_under_every_compression() {
    use parquet::basic::{Compression, GzipLevel, ZstdLevel};
    let codecs = [
        Compression::UNCOMPRESSED,
        Compression::SNAPPY,
        Compression::ZSTD(ZstdLevel::default()),
        Compression::GZIP(GzipLevel::default()),
        Compression::LZ4_RAW,
    ];
    for codec in codecs {
        let dir = tempfile::tempdir().unwrap();
        let (people, knows) = parquet_fixture_with(dir.path(), codec);
        let db_path = dir.path().join("store");
        let report = run(&opts(
            &db_path,
            &[format!("Person={people}")],
            &[format!("KNOWS={knows}")],
        ))
        .unwrap_or_else(|e| panic!("{codec:?}: {e}"));
        assert_eq!((report.nodes, report.relationships), (3, 2), "{codec:?}");
        let db = Database::open(db_path.to_str().unwrap()).unwrap();
        assert_eq!(
            count(&db, "MATCH (p:Person {name: 'bob'}) RETURN p.age"),
            41,
            "{codec:?}"
        );
        assert_eq!(
            count(&db, "MATCH (:Person)-[r:KNOWS]->(:Person) RETURN count(r)"),
            2,
            "{codec:?}"
        );
    }
}

#[test]
fn parquet_files_with_reordered_columns_are_refused() {
    use arrow_array::{ArrayRef, Int64Array, StringArray};
    use std::sync::Arc;
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.parquet");
    let b = dir.path().join("b.parquet");
    write_parquet(
        &a,
        vec![
            ("id:ID(P)", Arc::new(Int64Array::from(vec![1])) as ArrayRef),
            ("name", Arc::new(StringArray::from(vec!["ada"])) as ArrayRef),
        ],
    );
    write_parquet(
        &b,
        vec![
            ("name", Arc::new(StringArray::from(vec!["bob"])) as ArrayRef),
            ("id:ID(P)", Arc::new(Int64Array::from(vec![2])) as ArrayRef),
        ],
    );
    let spec = format!("P={},{}", a.display(), b.display());
    let err = run(&opts(&dir.path().join("store"), &[spec], &[])).unwrap_err();
    assert!(matches!(err, ImportError::Validation { .. }), "{err:?}");
}

#[test]
fn a_parquet_column_whose_first_value_is_null_keeps_its_type() {
    use arrow_array::{ArrayRef, Int64Array};
    use std::sync::Arc;
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("p.parquet");
    write_parquet(
        &p,
        vec![
            (
                "id:ID(P)",
                Arc::new(Int64Array::from(vec![1, 2])) as ArrayRef,
            ),
            (
                "n",
                Arc::new(Int64Array::from(vec![None, Some(7)])) as ArrayRef,
            ),
        ],
    );
    let db_path = dir.path().join("store");
    run(&opts(&db_path, &[format!("P={}", p.display())], &[])).unwrap();
    let db = Database::open(db_path.to_str().unwrap()).unwrap();
    assert_eq!(count(&db, "MATCH (p:P {id: 2}) RETURN p.n"), 7);
}
