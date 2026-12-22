use std::path::Path;
use std::sync::Arc;

use arrow_array::{ArrayRef, Int64Array, RecordBatch, StringArray};
use arrow_schema::{DataType, Field, Schema};

use crate::parquet::write_test_parquet;
use crate::source::open;

use super::*;

fn write_csv(dir: &Path, name: &str, body: &str) -> String {
    let path = dir.join(name);
    std::fs::write(&path, body).unwrap();
    path.to_string_lossy().into_owned()
}

fn write_pq(dir: &Path, name: &str, batch: &RecordBatch) -> String {
    let path = dir.join(name);
    write_test_parquet(&path, batch);
    path.to_string_lossy().into_owned()
}

fn drain_count(input: &mut Input) -> usize {
    let mut n = 0;
    while input.next_row().unwrap().is_some() {
        n += 1;
    }
    n
}

#[test]
fn group_phase_transitions_through_empty_header_only_and_resolved() {
    let dir = tempfile::tempdir().unwrap();
    let empty = write_csv(dir.path(), "0_empty.csv", "");
    let header_only = write_csv(dir.path(), "1_hdr.csv", "id:ID(P),name\n");
    let data = write_csv(dir.path(), "2_data.csv", "1,ada\n2,bob\n");
    let repeated = write_csv(dir.path(), "3_more.csv", "id:ID(P),name\n3,cy\n");
    let mut phase = GroupPhase::Unprimed;

    let mut input = open(&empty, None).unwrap();
    assert!(phase
        .prime(&mut input, &empty, Kind::Nodes)
        .unwrap()
        .is_none());
    assert!(matches!(phase, GroupPhase::Unprimed));

    let mut input = open(&header_only, None).unwrap();
    assert!(phase
        .prime(&mut input, &header_only, Kind::Nodes)
        .unwrap()
        .is_none());
    assert!(matches!(phase, GroupPhase::HeaderOnly(_)));

    let mut input = open(&data, None).unwrap();
    let resolved = phase
        .prime(&mut input, &data, Kind::Nodes)
        .unwrap()
        .expect("data file must resolve the group");
    assert_eq!(resolved.file, data.as_str());
    assert_eq!(drain_count(&mut input), 2);
    assert_eq!(
        resolved
            .layout
            .columns
            .iter()
            .map(|c| (c.display_name(), c.type_label()))
            .collect::<Vec<_>>(),
        vec![
            ("id:ID(P)".to_string(), Some("int".to_string())),
            ("name".to_string(), Some("string".to_string())),
        ]
    );

    let mut input = open(&repeated, None).unwrap();
    let resolved = phase
        .prime(&mut input, &repeated, Kind::Nodes)
        .unwrap()
        .expect("resolved group stays Ready");
    assert_eq!(resolved.file, data.as_str());
    assert_eq!(drain_count(&mut input), 1);
}

#[test]
fn group_phase_headerless_mismatched_and_wrong_kind_roles() {
    let dir = tempfile::tempdir().unwrap();
    let snap1 = write_csv(dir.path(), "s1.csv", "1\n2\n");
    let snap2 = write_csv(dir.path(), "s2.csv", "3\n");
    let mut phase = GroupPhase::Unprimed;

    let mut input = open(&snap1, None).unwrap();
    let resolved = phase
        .prime(&mut input, &snap1, Kind::Nodes)
        .unwrap()
        .expect("headerless data file must resolve");
    assert!(resolved.header.is_none());
    assert_eq!(drain_count(&mut input), 2);

    let mut input = open(&snap2, None).unwrap();
    assert!(phase
        .prime(&mut input, &snap2, Kind::Nodes)
        .unwrap()
        .is_some());
    assert_eq!(drain_count(&mut input), 1);

    let hdr = write_csv(dir.path(), "hdr.csv", "id:ID(P),name\n");
    let bad = write_csv(dir.path(), "bad.csv", "id:ID(P),other\n1,x\n");
    let mut mismatch_phase = GroupPhase::Unprimed;
    let mut input = open(&hdr, None).unwrap();
    assert!(mismatch_phase
        .prime(&mut input, &hdr, Kind::Nodes)
        .unwrap()
        .is_none());
    let mut input = open(&bad, None).unwrap();
    let err = mismatch_phase
        .prime(&mut input, &bad, Kind::Nodes)
        .err()
        .expect("mismatched header must fail");
    assert!(
        matches!(err, ImportError::Validation { message, .. } if message.contains("differs from the group's")),
    );

    let bad_node = write_csv(dir.path(), "bad_node.csv", "id:ID(P),:START_ID(P)\n1,1\n");
    let mut input = open(&bad_node, None).unwrap();
    let err = GroupPhase::Unprimed
        .prime(&mut input, &bad_node, Kind::Nodes)
        .err()
        .expect("START_ID in node file must fail");
    assert!(
        matches!(err, ImportError::Validation { message, .. } if message.contains("relationship file")),
    );

    let bad_rel = write_csv(
        dir.path(),
        "bad_rel.csv",
        ":START_ID(P),:END_ID(P),id:ID(P)\n1,2,3\n",
    );
    let mut input = open(&bad_rel, None).unwrap();
    let err = GroupPhase::Unprimed
        .prime(&mut input, &bad_rel, Kind::Rels)
        .err()
        .expect("ID in rel file must fail");
    assert!(
        matches!(err, ImportError::Validation { message, .. } if message.contains("node file")),
    );

    let float_id = write_csv(dir.path(), "float_id.csv", "id:ID(P)\n1.5\n");
    let mut input = open(&float_id, None).unwrap();
    let err = GroupPhase::Unprimed
        .prime(&mut input, &float_id, Kind::Nodes)
        .err()
        .expect("float id column must fail at resolve");
    assert!(
        matches!(err, ImportError::Validation { message, .. } if message.contains("must be an int or a string")),
    );
}

#[test]
fn group_phase_parquet_empty_then_matching_and_mismatched() {
    let dir = tempfile::tempdir().unwrap();
    let schema = Arc::new(Schema::new(vec![
        Field::new("id:ID(P)", DataType::Int64, false),
        Field::new("name", DataType::Utf8, false),
    ]));
    let empty_pq = write_pq(
        dir.path(),
        "empty.parquet",
        &RecordBatch::new_empty(Arc::clone(&schema)),
    );
    let data_batch = RecordBatch::try_new(
        schema,
        vec![
            Arc::new(Int64Array::from(vec![1])) as ArrayRef,
            Arc::new(StringArray::from(vec!["ada"])) as ArrayRef,
        ],
    )
    .unwrap();
    let data_pq = write_pq(dir.path(), "data.parquet", &data_batch);
    let bad_schema = Arc::new(Schema::new(vec![
        Field::new("name", DataType::Utf8, false),
        Field::new("id:ID(P)", DataType::Int64, false),
    ]));
    let bad_pq = write_pq(
        dir.path(),
        "bad.parquet",
        &RecordBatch::new_empty(bad_schema),
    );

    let mut phase = GroupPhase::Unprimed;
    let mut input = open(&empty_pq, None).unwrap();
    assert!(phase
        .prime(&mut input, &empty_pq, Kind::Nodes)
        .unwrap()
        .is_none());
    assert!(matches!(phase, GroupPhase::HeaderOnly(_)));

    let mut input = open(&data_pq, None).unwrap();
    let resolved = phase
        .prime(&mut input, &data_pq, Kind::Nodes)
        .unwrap()
        .expect("non-empty parquet must resolve");
    assert_eq!(drain_count(&mut input), 1);
    assert_eq!(resolved.file, data_pq.as_str());

    let mut input = open(&bad_pq, None).unwrap();
    let err = phase
        .prime(&mut input, &bad_pq, Kind::Nodes)
        .err()
        .expect("reordered parquet columns must fail");
    assert!(
        matches!(err, ImportError::Validation { message, .. } if message.contains("differ from the group's first file")),
    );
}
