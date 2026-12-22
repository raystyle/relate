//! `relate import` — mapping.

use relate::Database;
use relate_import::{parse_group, run, ImportError};

use crate::support::*;

#[test]
fn a_mapping_file_and_an_inline_mapping_import_plain_parquet() {
    let dir = tempfile::tempdir().unwrap();
    let (tags, links) = plain_parquet(dir.path());
    let header = write(
        dir.path(),
        "tags_header.csv",
        "tagId:ID(Tag),name,count:string\nId,TagName,Count\n",
    );
    let db_path = dir.path().join("store");
    let report = run(&opts(
        &db_path,
        &[format!("Tag={header},{tags}")],
        &[format!(
            "LINKS={{:START_ID(Tag)=src;:END_ID(Tag)=dst;since:int}},{links}"
        )],
    ))
    .unwrap();
    assert_eq!((report.nodes, report.relationships), (3, 2));
    let db = Database::open(db_path.to_str().unwrap()).unwrap();
    assert_eq!(text(&db, "MATCH (t:Tag {tagId: 20}) RETURN t.name"), "go");
    // the header's type wins over the file's int column
    assert_eq!(text(&db, "MATCH (t:Tag {tagId: 10}) RETURN t.count"), "5");
    // columns the mapping omits are not imported
    assert_eq!(
        count(&db, "MATCH (t:Tag) WHERE t.Unused IS NULL RETURN count(t)"),
        3
    );
    assert_eq!(
        count(&db, "MATCH (:Tag)-[r:LINKS]->(:Tag) RETURN sum(r.since)"),
        4003
    );
}

#[test]
fn an_inline_mapping_reads_same_named_columns_and_types_from_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let (tags, _) = plain_parquet(dir.path());
    let db_path = dir.path().join("store");
    run(&opts(
        &db_path,
        &[format!("Tag={{tagId:ID(Tag)=Id;Count}},{tags}")],
        &[],
    ))
    .unwrap();
    let db = Database::open(db_path.to_str().unwrap()).unwrap();
    assert_eq!(count(&db, "MATCH (t:Tag {tagId: 30}) RETURN t.Count"), 3);
}

#[test]
fn a_mapping_naming_a_missing_column_or_meeting_csv_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (tags, _) = plain_parquet(dir.path());
    let store = |n: &str| dir.path().join(n);
    let err = run(&opts(
        &store("a"),
        &[format!("Tag={{tagId:ID(Tag)=Nope}},{tags}")],
        &[],
    ))
    .unwrap_err();
    assert!(
        matches!(&err, ImportError::Validation { message, .. } if message.contains("'Nope'") && message.contains("TagName")),
        "{err:?}"
    );
    let csv = write(dir.path(), "t.csv", "id:ID(Tag)\n1\n");
    let err = run(&opts(
        &store("b"),
        &[format!("Tag={{tagId:ID(Tag)=id}},{csv}")],
        &[],
    ))
    .unwrap_err();
    assert!(matches!(err, ImportError::Validation { .. }), "{err:?}");
    let header = write(dir.path(), "h.csv", "tagId:ID(Tag)\nId\n");
    let err = run(&opts(
        &store("c"),
        &[format!("Tag={{tagId:ID(Tag)=Id}},{header},{tags}")],
        &[],
    ))
    .unwrap_err();
    assert!(matches!(err, ImportError::Usage(_)), "{err:?}");
    assert!(matches!(
        parse_group("Tag={a:ID(T)=x,f.parquet"),
        Err(ImportError::Usage(_))
    ));
    assert!(matches!(
        parse_group("Tag={:ID(T)},f.parquet"),
        Err(ImportError::Usage(_))
    ));
}

#[test]
fn a_quoted_inline_mapping_holds_spaces_separators_and_braces() {
    use arrow_array::{ArrayRef, Int64Array, StringArray};
    use std::sync::Arc;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("odd.parquet");
    write_parquet(
        &path,
        vec![
            ("the id", Arc::new(Int64Array::from(vec![1, 2])) as ArrayRef),
            (
                "full name; \"nick\", {x}=y",
                Arc::new(StringArray::from(vec!["ada", "bob"])) as ArrayRef,
            ),
        ],
    );
    let spec = format!(
        "P={{\"id:ID(P)\"=\"the id\"; \"who\"=\"full name; \"\"nick\"\", {{x}}=y\"}},{}",
        path.display()
    );
    let db_path = dir.path().join("store");
    run(&opts(&db_path, &[spec], &[])).unwrap();
    let db = Database::open(db_path.to_str().unwrap()).unwrap();
    assert_eq!(text(&db, "MATCH (p:P {id: 2}) RETURN p.who"), "bob");
    assert!(matches!(
        parse_group("P={\"a:ID(P)=x},f.parquet"),
        Err(ImportError::Usage(_))
    ));
}

#[test]
fn a_malformed_mapping_file_is_refused_with_its_own_message() {
    let dir = tempfile::tempdir().unwrap();
    let (tags, _) = plain_parquet(dir.path());
    let refused = |body: &str, want: &str| {
        let header = write(dir.path(), "m.csv", body);
        let store = dir.path().join(format!("s{}", body.len()));
        let err = run(&opts(&store, &[format!("Tag={header},{tags}")], &[])).unwrap_err();
        assert!(
            matches!(&err, ImportError::Validation { message, .. } if message.contains(want)),
            "{body:?}: {err:?}"
        );
        assert!(!store.exists(), "a refused mapping creates nothing");
    };
    refused("tagId:ID(Tag)\n", "two rows");
    refused("tagId:ID(Tag)\nId\nextra\n", "exactly two rows");
    refused(
        "tagId:ID(Tag),name\nId\n",
        "has 2 fields but its column row has 1",
    );
    refused("tagId:ID(Tag),name\nId,\n", "empty at field 2");
}

#[test]
fn a_space_after_a_comma_in_a_file_list_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let (tags, _) = plain_parquet(dir.path());
    let db_path = dir.path().join("store");
    run(&opts(
        &db_path,
        &[format!("Tag = {{tagId:ID(Tag)=Id; Count}},   {tags} , ")],
        &[],
    ))
    .unwrap();
    let db = Database::open(db_path.to_str().unwrap()).unwrap();
    assert_eq!(count(&db, "MATCH (t:Tag) RETURN count(t)"), 3);
}

#[test]
fn a_mapping_must_be_followed_by_a_comma() {
    let err = parse_group("P={id:ID(P)=id}file.parquet").unwrap_err();
    assert!(
        matches!(&err, ImportError::Usage(m) if m.contains("expected ','")),
        "{err:?}"
    );
}
