//! Regression tests for schema-declared promoted vector row budget (REL8-3041, ADR-0086).

use std::sync::Arc;

use arrow::array::{
    ArrayRef, FixedSizeBinaryArray, FixedSizeListArray, Float32Array, StringArray, StructArray,
};
use arrow::datatypes::{DataType, Field};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use relate_core::{Node, PropertyMap, Value, VectorCoordKind};
use relate_executor::Graph;
use relate_model::{VectorCoords, VectorFamily};

use super::super::super::encode::with_wide_shard_writer;
use super::super::super::fixtures::{
    assert_err, load_part, node_schema_with, write_raw_node_parquet,
};
use super::super::super::{
    decode_batch_rows, load_nodes, with_test_envelope, Origin, ShardCursor, ShardRules, MAX_FILE,
    MAX_PAGE, MAX_ROW_BYTES,
};
use super::super::{
    derive_columns, merge_columns, node_wide_batch, wide_schema, ColumnType, MIN_COLUMN_CAP,
};
use super::{VectorBuilder, VectorColumn};
use crate::snapshot::Kind;

fn null_vector(spec: VectorColumn, rows: usize) -> ArrayRef {
    let mut b = VectorBuilder::new(spec, rows);
    for _ in 0..rows {
        b.append_null();
    }
    b.finish().unwrap()
}

fn wide_spec() -> VectorColumn {
    let spec = VectorColumn::new(VectorCoordKind::Float64, VectorFamily::F64, 4096).unwrap();
    assert_eq!(spec.decoded_bytes(), 32768);
    spec
}

fn vector_columns(spec: VectorColumn, count: usize) -> Vec<(String, ColumnType)> {
    (1..=count)
        .map(|i| (format!("v{i}"), ColumnType::Vector(spec)))
        .collect()
}

fn reject_monolith(field: Field, array: ArrayRef, needle: &str, context: &str) {
    let schema = node_schema_with(field);
    let bytes = write_raw_node_parquet(schema, vec![array], 1).unwrap();
    assert_err(
        load_nodes(&Graph::default(), bytes, Origin::Monolith),
        needle,
        context,
    );
}

#[test]
fn v1_6_0_shard_with_96kib_promoted_vectors_opens_and_copies_with_scaled_batch_rows() {
    let spec = wide_spec();
    // 3 x 32 KiB = 96 KiB/row > MAX_PROMOTED_VECTOR_ROW_BYTES (64 KiB)
    let vector_row_bytes = 3 * 32768;
    assert_eq!(decode_batch_rows(vector_row_bytes), 682);

    let cols = vector_columns(spec, 3);
    let schema = wide_schema(Kind::Node, &cols);
    let bytes = write_raw_node_parquet(
        schema,
        vec![
            null_vector(spec, 1),
            null_vector(spec, 1),
            null_vector(spec, 1),
        ],
        1,
    )
    .unwrap();

    // 1. ShardRules::open accepts the 96 KiB/row schema and records scaled batch rows
    let builder =
        ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::from(bytes.clone())).unwrap();
    let rules = ShardRules::open(&builder, Kind::Node, 0..1).unwrap();
    assert_eq!(rules.decode_batch_rows(), 682);

    // 2. load_part opens and decodes cleanly with scaled batch size
    let graph = Graph::default();
    load_part(load_nodes, &graph, &bytes).unwrap();

    // 3. ShardCursor::open_bytes opens cleanly and copies
    let cursor =
        ShardCursor::open_bytes("nodes/p.parquet", bytes.clone(), Kind::Node, 0..1).unwrap();
    with_wide_shard_writer(Kind::Node, &cols, MAX_FILE, |w| cursor.take(&[0], w)).unwrap();
}

#[test]
fn crafted_shard_exceeding_decoded_envelope_is_rejected_pre_decode() {
    let spec = wide_spec();
    // 3 x 32 KiB = 96 KiB/row = 98,304 bytes/row
    let cols = vector_columns(spec, 3);
    let schema = wide_schema(Kind::Node, &cols);
    let bytes = write_raw_node_parquet(
        schema,
        vec![
            null_vector(spec, 1),
            null_vector(spec, 1),
            null_vector(spec, 1),
        ],
        1,
    )
    .unwrap();

    // With envelope().decoded = 50,000 bytes (< 98,304 bytes for 1 row):
    with_test_envelope(MAX_PAGE, MAX_ROW_BYTES, 50_000, || {
        let builder =
            ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::from(bytes.clone())).unwrap();
        assert_err(
            ShardRules::open(&builder, Kind::Node, 0..1),
            "actual decoded bytes",
            "ShardRules::open envelope",
        );

        assert_err(
            load_part(load_nodes, &Graph::default(), &bytes),
            "actual decoded bytes",
            "load_part envelope",
        );

        assert_err(
            ShardCursor::open_bytes("nodes/p.parquet", bytes.clone(), Kind::Node, 0..1),
            "actual decoded bytes",
            "ShardCursor::open_bytes envelope",
        );
    });
}

#[test]
fn crafted_shard_at_row_cap_exceeding_decoded_envelope_is_rejected_by_shard_rules_open() {
    let spec = wide_spec();
    // 2 x 32 KiB = 64 KiB/row == MAX_PROMOTED_VECTOR_ROW_BYTES
    let cols = vector_columns(spec, 2);
    let schema = wide_schema(Kind::Node, &cols);
    let num_rows = 2;
    let bytes = write_raw_node_parquet(
        schema,
        vec![null_vector(spec, num_rows), null_vector(spec, num_rows)],
        num_rows,
    )
    .unwrap();

    // Total declared vector bytes = 2 rows * 64 KiB = 128 KiB = 131,072 bytes.
    // Narrow decoded envelope to 100,000 bytes (< 131,072 bytes).
    with_test_envelope(MAX_PAGE, MAX_ROW_BYTES, 100_000, || {
        let builder =
            ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::from(bytes.clone())).unwrap();
        assert_err(
            ShardRules::open(&builder, Kind::Node, 0..num_rows as i64),
            "actual decoded bytes",
            "ShardRules::open envelope",
        );
    });
}

#[test]
fn derive_and_merge_columns_cap_at_vector_row_budget_and_overflow_survives_residual() {
    let make_vec = |val: f64| {
        let xs = vec![val; 4096];
        Value::vector(VectorCoordKind::Float64, VectorCoords::from_f64(xs))
    };

    let spec = wide_spec();

    let mut props = PropertyMap::new();
    props.insert("v1".to_string(), make_vec(1.0));
    props.insert("v2".to_string(), make_vec(2.0));
    props.insert("v3".to_string(), make_vec(3.0));
    let props = Arc::new(props);

    // 1. derive_columns promotes at most 2 x 32 KiB = 64 KiB; v3 overflows into residual
    let cols = derive_columns(&[0], |_| Some(Arc::clone(&props)));
    assert_eq!(
        cols,
        vec![
            ("v1".to_string(), ColumnType::Vector(spec)),
            ("v2".to_string(), ColumnType::Vector(spec)),
        ]
    );

    // 2. merge_columns respects the same cap
    let carried = vec![
        ("v1".to_string(), ColumnType::Vector(spec)),
        ("v2".to_string(), ColumnType::Vector(spec)),
    ];
    let derived = vec![("v3".to_string(), ColumnType::Vector(spec))];
    let merged = merge_columns(&carried, derived, MIN_COLUMN_CAP);
    assert_eq!(merged, carried);

    // 3. Write nodes and ensure overflow v3 survives losslessly through residual JSON
    let nodes = vec![Node::new(
        0,
        Arc::new(vec!["Doc".to_string()]),
        Arc::clone(&props),
    )];
    let (bytes, ()) = with_wide_shard_writer(Kind::Node, &cols, MAX_FILE, |w| {
        w.write_rows(&node_wide_batch(&cols, &nodes)?)
    })
    .unwrap();

    let graph = Graph::default();
    load_nodes(&graph, bytes.to_vec(), Origin::Part(0..1)).unwrap();
    let loaded = graph.node_at(0, 1).unwrap();
    assert_eq!(loaded.properties().get("v1"), Some(&make_vec(1.0)));
    assert_eq!(loaded.properties().get("v2"), Some(&make_vec(2.0)));
    assert_eq!(loaded.properties().get("v3"), Some(&make_vec(3.0)));
}

#[test]
fn crafted_monolith_with_invalid_dimension_is_rejected_at_open() {
    let item_field = Arc::new(Field::new("item", DataType::Float32, false));
    // Dimension 0 is outside VECTOR_DIMENSION_RANGE (1..=4096)
    let bad_list_field = Field::new(
        "bad_vector",
        DataType::FixedSizeList(Arc::clone(&item_field), 0),
        true,
    );
    let child = Arc::new(Float32Array::from(Vec::<f32>::new()));
    let list_arr = Arc::new(FixedSizeListArray::new(
        item_field,
        0,
        child,
        Some(arrow::buffer::NullBuffer::new_null(1)),
    ));
    reject_monolith(
        bad_list_field,
        list_arr,
        "fixed-size list dimension out of range",
        "invalid dimension monolith",
    );
}

#[test]
fn merge_columns_preserves_carried_v1_6_0_columns_over_budget_without_panicking() {
    let spec = wide_spec();
    // 3 x 32 KiB = 96 KiB/row carried from a v1.6.0 part (> 64 KiB)
    let carried = vector_columns(spec, 3);
    let derived = vec![
        ("v4".to_string(), ColumnType::Vector(spec)),
        ("scalar".to_string(), ColumnType::Int),
    ];
    let merged = merge_columns(&carried, derived, MIN_COLUMN_CAP);
    // Preserves all 3 carried columns, adds scalar column, adds no further vector column
    assert_eq!(
        merged,
        vec![
            ("scalar".to_string(), ColumnType::Int),
            ("v1".to_string(), ColumnType::Vector(spec)),
            ("v2".to_string(), ColumnType::Vector(spec)),
            ("v3".to_string(), ColumnType::Vector(spec)),
        ]
    );
}

#[test]
fn crafted_monolith_with_struct_wrapped_overbudget_vector_is_rejected_at_open() {
    let spec = wide_spec();
    // Wrap 3 x 32 KiB = 96 KiB vector fields inside a Struct
    let fields: arrow::datatypes::Fields = vec![
        Arc::new(spec.field("v1".to_string())),
        Arc::new(spec.field("v2".to_string())),
        Arc::new(spec.field("v3".to_string())),
    ]
    .into();
    let struct_field = Field::new("wrapped_vectors", DataType::Struct(fields.clone()), true);
    let struct_arr = Arc::new(StructArray::new(
        fields,
        vec![
            null_vector(spec, 1),
            null_vector(spec, 1),
            null_vector(spec, 1),
        ],
        Some(arrow::buffer::NullBuffer::new_null(1)),
    ));
    with_test_envelope(MAX_PAGE, MAX_ROW_BYTES, 50_000, || {
        reject_monolith(
            struct_field,
            struct_arr,
            "actual decoded bytes",
            "struct wrapped vector monolith",
        );
    });
}

#[test]
fn crafted_monolith_with_variable_width_fixed_size_list_is_rejected_at_open() {
    let item_field = Arc::new(Field::new("item", DataType::Utf8, false));
    let bad_list_field = Field::new(
        "bad_vector",
        DataType::FixedSizeList(Arc::clone(&item_field), 4),
        true,
    );
    let child = Arc::new(StringArray::from(vec![""; 4]));
    let list_arr = Arc::new(FixedSizeListArray::new(
        item_field,
        4,
        child,
        Some(arrow::buffer::NullBuffer::new_null(1)),
    ));
    reject_monolith(
        bad_list_field,
        list_arr,
        "fixed-size list item width",
        "variable width item monolith",
    );
}

#[test]
fn crafted_monolith_with_fixed_size_binary_is_rejected_at_open() {
    let width = 1024;
    let bad_field = Field::new("bad_binary", DataType::FixedSizeBinary(width), true);
    let child = Arc::new(
        FixedSizeBinaryArray::try_new(
            width,
            arrow::buffer::Buffer::from_vec(vec![0u8; width as usize]),
            None,
        )
        .unwrap(),
    );
    reject_monolith(
        bad_field,
        child,
        "fixed-size binary column",
        "fixed-size binary monolith",
    );
}

#[test]
fn copy_into_target_with_wide_missing_vectors_slices_at_batch_budget() {
    let spec = wide_spec();
    // Source part has 1024 bare rows with no vector columns
    let num_rows = 1024;
    let source_ids: Vec<i64> = (0..num_rows as i64).collect();
    let source_bytes =
        write_raw_node_parquet(wide_schema(Kind::Node, &[]), vec![], num_rows).unwrap();

    // Target part schema declares 3 x 32 KiB = 96 KiB/row vector columns
    let target_cols = vector_columns(spec, 3);

    let cursor = ShardCursor::open_bytes(
        "nodes/p.parquet",
        source_bytes,
        Kind::Node,
        0..num_rows as i64,
    )
    .unwrap();
    // Copying 1024 rows must succeed, automatically slicing into 682 + 342 rows to respect the 64 MiB batch budget!
    with_wide_shard_writer(Kind::Node, &target_cols, MAX_FILE, |w| {
        cursor.take(&source_ids, w)
    })
    .unwrap();
}

#[test]
fn narrow_integer_vector_decoded_bytes_charges_retained_in_memory_width() {
    let spec_i8 = VectorColumn::new(VectorCoordKind::Int8, VectorFamily::I64, 4096).unwrap();
    // In memory, coordinates are retained as i64 (8 bytes each) even though
    // packed in Arrow as Int8 (1 byte each). The ADR-0086 envelope must charge
    // the retained memory width (32 KiB) to prevent under-counting by up to 8x.
    assert_eq!(spec_i8.decoded_bytes(), 4096 * 8);

    let spec_i16 = VectorColumn::new(VectorCoordKind::Int16, VectorFamily::I64, 1024).unwrap();
    assert_eq!(spec_i16.decoded_bytes(), 1024 * 8);

    let spec_i32 = VectorColumn::new(VectorCoordKind::Int32, VectorFamily::I64, 1024).unwrap();
    assert_eq!(spec_i32.decoded_bytes(), 1024 * 8);
}
