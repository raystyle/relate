use std::collections::HashMap;
use std::sync::Arc;

use arrow::array::{
    ArrayRef, FixedSizeBinaryArray, FixedSizeListArray, Float16Array, Float32Array, Float64Array,
};
use arrow::buffer::Buffer;
use arrow::datatypes::{DataType, Field};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use relate_core::{Error, Node, PropertyMap, Relationship, Value, VectorCoordKind};
use relate_executor::Graph;
use relate_model::{arrow_vector_value_type, VectorCoords, VectorFamily, ARROW_VALUE_TYPE_KEY};

use super::super::super::encode::with_wide_shard_writer;
use super::super::super::fixtures::{assert_refused, node_schema_with, write_raw_node_parquet};
use super::super::super::{
    load_nodes, load_rels, preflight, Origin, ShardCursor, ShardRules, MAX_FILE,
};
use super::super::{
    adapt_copied_batch, derive_columns, node_wide_batch, recover_columns, rel_wide_batch,
    wide_schema, ColumnType,
};
use super::{HalfF16, VectorColumn, MAX_PROMOTED_VECTOR_DIM};
use crate::snapshot::Kind;

fn props(pairs: &[(&str, Value)]) -> Arc<PropertyMap> {
    let mut map = PropertyMap::new();
    for (k, v) in pairs {
        map.insert((*k).to_string(), v.clone());
    }
    Arc::new(map)
}

fn node(id: i64, pairs: &[(&str, Value)]) -> Node {
    Node::new(id, Arc::new(vec!["Doc".to_string()]), props(pairs))
}

fn rel(id: i64, start: i64, end: i64, pairs: &[(&str, Value)]) -> Relationship {
    Relationship::new(id, start, end, "SIMILAR".to_string(), props(pairs))
}

/// Every `(coord, family)` combination legal in Relate, including exact `Int`
/// values past `2^53` and `i64` extremes under every float kind (ADR-0735).
fn every_vector_shape() -> Vec<(&'static str, Value, DataType)> {
    vec![
        (
            "f32",
            Value::vector(
                VectorCoordKind::Float32,
                VectorCoords::from_f32(vec![-0.0f32, 0.5, f32::MIN_POSITIVE, f32::MAX]),
            ),
            DataType::Float32,
        ),
        (
            "f64",
            Value::vector(
                VectorCoordKind::Float64,
                VectorCoords::from_f64(vec![-0.0f64, 0.1, f64::MIN_POSITIVE, -1.25e200]),
            ),
            DataType::Float64,
        ),
        (
            "f16",
            Value::vector(
                VectorCoordKind::Float16,
                VectorCoords::from_f16_bits(vec![0x8000u16, 0x0001, 0x3c00, 0x7bff]),
            ),
            DataType::Float16,
        ),
        (
            "bf16",
            Value::vector(
                VectorCoordKind::BFloat16,
                VectorCoords::from_bf16_bits(vec![0x8000u16, 0x0001, 0x3f80, 0x7f7f]),
            ),
            DataType::FixedSizeBinary(2),
        ),
        (
            "i8",
            Value::vector(
                VectorCoordKind::Int8,
                VectorCoords::from_int(vec![i8::MIN as i64, -1, 0, i8::MAX as i64]),
            ),
            DataType::Int8,
        ),
        (
            "i16",
            Value::vector(
                VectorCoordKind::Int16,
                VectorCoords::from_int(vec![i16::MIN as i64, -1, 0, i16::MAX as i64]),
            ),
            DataType::Int16,
        ),
        (
            "i32",
            Value::vector(
                VectorCoordKind::Int32,
                VectorCoords::from_int(vec![i32::MIN as i64, -1, 0, i32::MAX as i64]),
            ),
            DataType::Int32,
        ),
        (
            "i64",
            Value::vector(
                VectorCoordKind::Int64,
                VectorCoords::from_int(vec![i64::MIN, (1i64 << 53) + 1, 0, i64::MAX]),
            ),
            DataType::Int64,
        ),
        (
            "int_under_f16",
            Value::vector(
                VectorCoordKind::Float16,
                VectorCoords::from_int(vec![i64::MIN, (1i64 << 53) + 1, -1, i64::MAX]),
            ),
            DataType::Int64,
        ),
        (
            "int_under_bf16",
            Value::vector(
                VectorCoordKind::BFloat16,
                VectorCoords::from_int(vec![i64::MIN, (1i64 << 53) + 1, -1, i64::MAX]),
            ),
            DataType::Int64,
        ),
        (
            "int_under_f32",
            Value::vector(
                VectorCoordKind::Float32,
                VectorCoords::from_int(vec![i64::MIN, (1i64 << 53) + 1, -1, i64::MAX]),
            ),
            DataType::Int64,
        ),
        (
            "int_under_f64",
            Value::vector(
                VectorCoordKind::Float64,
                VectorCoords::from_int(vec![i64::MIN, (1i64 << 53) + 1, -1, i64::MAX]),
            ),
            DataType::Int64,
        ),
    ]
}

fn assert_vector_bit_exact(got: &Value, expected: &Value, label: &str) {
    match (got, expected) {
        (
            Value::Vector {
                coord: gc,
                coords: gx,
            },
            Value::Vector {
                coord: ec,
                coords: ex,
            },
        ) => {
            assert_eq!(gc, ec, "{label}: coord kind");
            assert_eq!(
                gx.to_durable_bytes(),
                ex.to_durable_bytes(),
                "{label}: durable bit pattern"
            );
        }
        other => panic!("{label}: expected vector, got {other:?}"),
    }
}

#[test]
fn every_vector_family_and_int_under_float_round_trips_bit_exact_with_nulls() {
    for (label, vec_val, expected_item_dt) in every_vector_shape() {
        let nodes = vec![
            node(0, &[("emb", vec_val.clone())]),
            // Null / absent row beside promoted rows.
            node(1, &[]),
            node(2, &[("emb", vec_val.clone())]),
        ];
        let ids = [0i64, 1, 2];
        let cols = derive_columns(&ids, |id| {
            Some(Arc::clone(nodes[id as usize].properties_arc()))
        });
        assert_eq!(cols.len(), 1, "{label}: key must promote");
        assert_eq!(cols[0].0, "emb", "{label}");

        // External Arrow/Parquet interop: schema exposes standard FixedSizeList.
        let schema = wide_schema(Kind::Node, &cols);
        let field = schema.field_with_name("p_emb").unwrap();
        let DataType::FixedSizeList(item, size) = field.data_type() else {
            panic!(
                "{label}: expected FixedSizeList, got {:?}",
                field.data_type()
            );
        };
        assert_eq!(*size, 4, "{label}");
        assert_eq!(item.data_type(), &expected_item_dt, "{label}");
        assert!(!item.is_nullable(), "{label}");
        assert_eq!(recover_columns(Kind::Node, &schema), Some(cols.clone()));

        let (bytes, ()) = with_wide_shard_writer(Kind::Node, &cols, MAX_FILE, |w| {
            w.write_rows(&node_wide_batch(&cols, &nodes)?)
        })
        .unwrap();

        // Plain external Parquet reader sees FixedSizeList with no dictionary page.
        let reader_builder = ParquetRecordBatchReaderBuilder::try_new(bytes.clone()).unwrap();
        let rg = reader_builder.metadata().row_group(0);
        let emb_col = rg
            .columns()
            .iter()
            .find(|c| c.column_path().parts().first().map(String::as_str) == Some("p_emb"))
            .expect("p_emb leaf column");
        assert!(
            emb_col.dictionary_page_offset().is_none(),
            "{label}: vector column must not write a dictionary page"
        );
        assert_eq!(
            reader_builder
                .schema()
                .field_with_name("p_emb")
                .unwrap()
                .data_type(),
            field.data_type(),
            "{label}: Arrow schema preserved through Parquet"
        );

        let graph = Graph::default();
        load_nodes(&graph, bytes.to_vec(), Origin::Part(0..3)).unwrap();
        assert_vector_bit_exact(
            graph
                .node_at(0, 1)
                .unwrap()
                .properties()
                .get("emb")
                .unwrap(),
            &vec_val,
            label,
        );
        assert!(
            graph
                .node_at(1, 1)
                .unwrap()
                .properties()
                .get("emb")
                .is_none(),
            "{label}: absent row stays absent"
        );
        assert_vector_bit_exact(
            graph
                .node_at(2, 1)
                .unwrap()
                .properties()
                .get("emb")
                .unwrap(),
            &vec_val,
            label,
        );

        // Relationship shard round-trip too.
        let rels = vec![rel(0, 0, 2, &[("emb", vec_val.clone())]), rel(1, 2, 0, &[])];
        let (rel_bytes, ()) = with_wide_shard_writer(Kind::Rel, &cols, MAX_FILE, |w| {
            w.write_rows(&rel_wide_batch(&cols, &rels)?)
        })
        .unwrap();
        load_rels(&graph, rel_bytes.to_vec(), Origin::Part(0..2)).unwrap();
        assert_vector_bit_exact(
            graph.rel_at(0, 1).unwrap().properties().get("emb").unwrap(),
            &vec_val,
            label,
        );
        assert!(graph
            .rel_at(1, 1)
            .unwrap()
            .properties()
            .get("emb")
            .is_none());
    }
}

#[test]
fn mixed_dimension_kind_family_empty_and_overwide_vectors_stay_residual() {
    let f32_2 = Value::vector(
        VectorCoordKind::Float32,
        VectorCoords::from_f32(vec![1.0, 2.0]),
    );
    let f32_3 = Value::vector(
        VectorCoordKind::Float32,
        VectorCoords::from_f32(vec![1.0, 2.0, 3.0]),
    );
    let f64_2 = Value::vector(
        VectorCoordKind::Float64,
        VectorCoords::from_f64(vec![1.0, 2.0]),
    );
    let int_under_f32_2 =
        Value::vector(VectorCoordKind::Float32, VectorCoords::from_int(vec![1, 2]));
    let i8_2 = Value::vector(VectorCoordKind::Int8, VectorCoords::from_int(vec![1, 2]));
    let i16_2 = Value::vector(VectorCoordKind::Int16, VectorCoords::from_int(vec![1, 2]));
    let empty = Value::vector(VectorCoordKind::Float32, VectorCoords::from_f32(vec![]));
    let overwide = Value::vector(
        VectorCoordKind::Float32,
        VectorCoords::from_f32(vec![0.0; MAX_PROMOTED_VECTOR_DIM + 1]),
    );

    for (label, a, b) in [
        ("mixed dim", &f32_2, &f32_3),
        ("mixed coord kind float", &f32_2, &f64_2),
        ("mixed family same kind", &f32_2, &int_under_f32_2),
        ("mixed int kind", &i8_2, &i16_2),
        ("empty vector", &empty, &empty),
        ("over-wide vector", &overwide, &overwide),
    ] {
        let rows = [props(&[("v", a.clone())]), props(&[("v", b.clone())])];
        let cols = derive_columns(&[0, 1], |id| Some(Arc::clone(&rows[id as usize])));
        assert!(cols.is_empty(), "{label} must stay residual: {cols:?}");
    }

    // Exact upper bound promotes.
    let at_cap = Value::vector(
        VectorCoordKind::Float16,
        VectorCoords::from_f16_bits(vec![0x3c00; MAX_PROMOTED_VECTOR_DIM]),
    );
    let rows = [props(&[("v", at_cap)])];
    let cols = derive_columns(&[0], |id| Some(Arc::clone(&rows[id as usize])));
    assert_eq!(
        cols,
        vec![(
            "v".to_string(),
            ColumnType::Vector(
                VectorColumn::new(
                    VectorCoordKind::Float16,
                    VectorFamily::F16,
                    MAX_PROMOTED_VECTOR_DIM,
                )
                .unwrap(),
            )
        )]
    );
}

#[test]
fn carried_vector_column_reroutes_mismatched_values_to_residual_and_round_trips() {
    let f32_2 = Value::vector(
        VectorCoordKind::Float32,
        VectorCoords::from_f32(vec![1.5, -2.5]),
    );
    let f32_3 = Value::vector(
        VectorCoordKind::Float32,
        VectorCoords::from_f32(vec![1.0, 2.0, 3.0]),
    );
    let int_f32_2 = Value::vector(
        VectorCoordKind::Float32,
        VectorCoords::from_int(vec![(1i64 << 53) + 1, i64::MAX]),
    );
    let f16_2 = Value::vector(
        VectorCoordKind::Float16,
        VectorCoords::from_f16_bits(vec![0x3c00, 0xc000]),
    );
    let str_val = Value::String("not a vector".into());

    let cols = vec![(
        "v".to_string(),
        ColumnType::Vector(
            VectorColumn::new(VectorCoordKind::Float32, VectorFamily::F32, 2).unwrap(),
        ),
    )];
    let nodes = vec![
        node(0, &[("v", f32_2.clone())]),
        node(1, &[("v", f32_3.clone())]),
        node(2, &[("v", int_f32_2.clone())]),
        node(3, &[("v", f16_2.clone())]),
        node(4, &[("v", str_val.clone())]),
        node(5, &[]),
    ];
    let (bytes, ()) = with_wide_shard_writer(Kind::Node, &cols, MAX_FILE, |w| {
        w.write_rows(&node_wide_batch(&cols, &nodes)?)
    })
    .unwrap();
    let graph = Graph::default();
    load_nodes(&graph, bytes.to_vec(), Origin::Part(0..6)).unwrap();

    assert_vector_bit_exact(
        graph.node_at(0, 1).unwrap().properties().get("v").unwrap(),
        &f32_2,
        "matching row",
    );
    assert_vector_bit_exact(
        graph.node_at(1, 1).unwrap().properties().get("v").unwrap(),
        &f32_3,
        "rerouted dim mismatch",
    );
    assert_vector_bit_exact(
        graph.node_at(2, 1).unwrap().properties().get("v").unwrap(),
        &int_f32_2,
        "rerouted int-under-float",
    );
    assert_vector_bit_exact(
        graph.node_at(3, 1).unwrap().properties().get("v").unwrap(),
        &f16_2,
        "rerouted kind mismatch",
    );
    assert_eq!(
        graph.node_at(4, 1).unwrap().properties().get("v"),
        Some(&str_val)
    );
    assert_eq!(graph.node_at(5, 1).unwrap().properties().get("v"), None);
}

#[test]
fn copy_forward_and_adapt_copied_batch_handle_promoted_and_absent_vector_columns() {
    let f16_a = Value::vector(
        VectorCoordKind::Float16,
        VectorCoords::from_f16_bits(vec![0x3c00, 0x4000]),
    );
    let bf16_b = Value::vector(
        VectorCoordKind::BFloat16,
        VectorCoords::from_bf16_bits(vec![0x3f80, 0xc000]),
    );
    let src_cols = vec![(
        "a".to_string(),
        ColumnType::Vector(
            VectorColumn::new(VectorCoordKind::Float16, VectorFamily::F16, 2).unwrap(),
        ),
    )];
    let dst_cols = vec![
        src_cols[0].clone(),
        (
            "b".to_string(),
            ColumnType::Vector(
                VectorColumn::new(VectorCoordKind::BFloat16, VectorFamily::Bf16, 2).unwrap(),
            ),
        ),
    ];

    let src_nodes = vec![
        node(0, &[("a", f16_a.clone())]),
        node(1, &[("a", f16_a.clone())]),
        node(2, &[]),
        node(3, &[("a", f16_a.clone())]),
    ];
    let (src_bytes, ()) = with_wide_shard_writer(Kind::Node, &src_cols, MAX_FILE, |w| {
        w.write_rows(&node_wide_batch(&src_cols, &src_nodes)?)
    })
    .unwrap();

    // Copy a sliced subset [1, 2, 3] into a wider target carrying a new `b`
    // vector column absent from the source, plus append a new row 4 with `b`.
    let cursor = ShardCursor::open_bytes("src", src_bytes.to_vec(), Kind::Node, 0..4).unwrap();
    let new_nodes = vec![node(4, &[("a", f16_a.clone()), ("b", bf16_b.clone())])];
    let (dst_bytes, ()) = with_wide_shard_writer(Kind::Node, &dst_cols, MAX_FILE, |w| {
        let _ = cursor.take(&[1, 2, 3], w)?;
        w.write_rows(&node_wide_batch(&dst_cols, &new_nodes)?)
    })
    .unwrap();

    let builder = preflight(dst_bytes.clone()).unwrap();
    let rules = ShardRules::open(&builder, Kind::Node, 1..5).unwrap();
    assert_eq!(rules.columns(), dst_cols.as_slice());

    let graph = Graph::default();
    load_nodes(&graph, dst_bytes.to_vec(), Origin::Part(1..5)).unwrap();
    assert_vector_bit_exact(
        graph.node_at(1, 1).unwrap().properties().get("a").unwrap(),
        &f16_a,
        "copied sliced row 1",
    );
    assert!(graph.node_at(1, 1).unwrap().properties().get("b").is_none());
    assert!(graph.node_at(2, 1).unwrap().properties().get("a").is_none());
    assert_vector_bit_exact(
        graph.node_at(3, 1).unwrap().properties().get("a").unwrap(),
        &f16_a,
        "copied sliced row 3",
    );
    assert_vector_bit_exact(
        graph.node_at(4, 1).unwrap().properties().get("b").unwrap(),
        &bf16_b,
        "encoded row 4",
    );

    // Same physical FixedSizeList<Int64, 2> with different relate.value_type
    // metadata must be refused by adapt_copied_batch (no silent retyping).
    let int_under_f32 = vec![(
        "v".to_string(),
        ColumnType::Vector(
            VectorColumn::new(VectorCoordKind::Float32, VectorFamily::I64, 2).unwrap(),
        ),
    )];
    let int64_vec = vec![(
        "v".to_string(),
        ColumnType::Vector(
            VectorColumn::new(VectorCoordKind::Int64, VectorFamily::I64, 2).unwrap(),
        ),
    )];
    let batch = node_wide_batch(
        &int_under_f32,
        &[node(
            0,
            &[(
                "v",
                Value::vector(VectorCoordKind::Float32, VectorCoords::from_int(vec![1, 2])),
            )],
        )],
    )
    .unwrap();
    let err = adapt_copied_batch(&batch, &wide_schema(Kind::Node, &int64_vec)).unwrap_err();
    assert!(matches!(err, Error::Storage(_)), "{err}");
}

#[test]
fn recover_columns_rejects_malformed_vector_fields() {
    let fsl = |item: Field, size: i32| DataType::FixedSizeList(Arc::new(item), size);
    let md = |pairs: &[(&str, &str)]| -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    };
    let f32_marker = arrow_vector_value_type(VectorCoordKind::Float32);

    let bad_fields = vec![
        // Missing metadata.
        Field::new(
            "p_v",
            fsl(Field::new("item", DataType::Float32, false), 2),
            true,
        ),
        // Extra metadata key.
        Field::new(
            "p_v",
            fsl(Field::new("item", DataType::Float32, false), 2),
            true,
        )
        .with_metadata(md(&[(ARROW_VALUE_TYPE_KEY, &f32_marker), ("extra", "1")])),
        // Bad prefix / unknown coord.
        Field::new(
            "p_v",
            fsl(Field::new("item", DataType::Float32, false), 2),
            true,
        )
        .with_metadata(md(&[(ARROW_VALUE_TYPE_KEY, "vector-v2:FLOAT32")])),
        Field::new(
            "p_v",
            fsl(Field::new("item", DataType::Float32, false), 2),
            true,
        )
        .with_metadata(md(&[(ARROW_VALUE_TYPE_KEY, "vector-v1:FP8")])),
        // Nullable item or wrong item name or item metadata.
        Field::new(
            "p_v",
            fsl(Field::new("item", DataType::Float32, true), 2),
            true,
        )
        .with_metadata(md(&[(ARROW_VALUE_TYPE_KEY, &f32_marker)])),
        Field::new(
            "p_v",
            fsl(Field::new("elem", DataType::Float32, false), 2),
            true,
        )
        .with_metadata(md(&[(ARROW_VALUE_TYPE_KEY, &f32_marker)])),
        Field::new(
            "p_v",
            fsl(
                Field::new("item", DataType::Float32, false).with_metadata(md(&[("k", "v")])),
                2,
            ),
            true,
        )
        .with_metadata(md(&[(ARROW_VALUE_TYPE_KEY, &f32_marker)])),
        // Non-nullable outer field.
        Field::new(
            "p_v",
            fsl(Field::new("item", DataType::Float32, false), 2),
            false,
        )
        .with_metadata(md(&[(ARROW_VALUE_TYPE_KEY, &f32_marker)])),
        // Zero or over-cap dimension.
        Field::new(
            "p_v",
            fsl(Field::new("item", DataType::Float32, false), 0),
            true,
        )
        .with_metadata(md(&[(ARROW_VALUE_TYPE_KEY, &f32_marker)])),
        Field::new(
            "p_v",
            fsl(
                Field::new("item", DataType::Float32, false),
                (MAX_PROMOTED_VECTOR_DIM + 1) as i32,
            ),
            true,
        )
        .with_metadata(md(&[(ARROW_VALUE_TYPE_KEY, &f32_marker)])),
        // Mismatched (coord, item DataType) pairings.
        Field::new(
            "p_v",
            fsl(Field::new("item", DataType::Float16, false), 2),
            true,
        )
        .with_metadata(md(&[(ARROW_VALUE_TYPE_KEY, &f32_marker)])),
        Field::new(
            "p_v",
            fsl(Field::new("item", DataType::Float32, false), 2),
            true,
        )
        .with_metadata(md(&[(ARROW_VALUE_TYPE_KEY, "vector-v1:FLOAT")])),
        Field::new(
            "p_v",
            fsl(Field::new("item", DataType::Int64, false), 2),
            true,
        )
        .with_metadata(md(&[(ARROW_VALUE_TYPE_KEY, "vector-v1:INTEGER8")])),
        Field::new(
            "p_v",
            fsl(Field::new("item", DataType::Float16, false), 2),
            true,
        )
        .with_metadata(md(&[(ARROW_VALUE_TYPE_KEY, "vector-v1:BFLOAT16")])),
        // Flat scalar column carrying stray metadata.
        Field::new("p_v", DataType::Int64, true)
            .with_metadata(md(&[(ARROW_VALUE_TYPE_KEY, "vector-v1:INTEGER")])),
    ];
    for (idx, field) in bad_fields.into_iter().enumerate() {
        assert_eq!(
            recover_columns(Kind::Node, &node_schema_with(field)),
            None,
            "malformed vector field case {idx} must be refused"
        );
    }
}

#[test]
fn crafted_non_finite_vector_columns_fail_closed_without_panicking() {
    let cases: Vec<(&str, VectorColumn, ArrayRef)> = vec![
        (
            "f32 NaN",
            VectorColumn::new(VectorCoordKind::Float32, VectorFamily::F32, 2).unwrap(),
            Arc::new(Float32Array::from(vec![1.0f32, f32::NAN])),
        ),
        (
            "f32 Inf",
            VectorColumn::new(VectorCoordKind::Float32, VectorFamily::F32, 2).unwrap(),
            Arc::new(Float32Array::from(vec![f32::INFINITY, 0.0f32])),
        ),
        (
            "f64 NaN",
            VectorColumn::new(VectorCoordKind::Float64, VectorFamily::F64, 2).unwrap(),
            Arc::new(Float64Array::from(vec![0.0f64, f64::NAN])),
        ),
        (
            "f16 NaN",
            VectorColumn::new(VectorCoordKind::Float16, VectorFamily::F16, 2).unwrap(),
            Arc::new(Float16Array::from(vec![
                HalfF16::from_bits(0x3c00),
                HalfF16::from_bits(0x7e00),
            ])),
        ),
        (
            "bf16 Inf",
            VectorColumn::new(VectorCoordKind::BFloat16, VectorFamily::Bf16, 2).unwrap(),
            Arc::new(
                FixedSizeBinaryArray::try_new(
                    2,
                    Buffer::from_vec(vec![0x80u8, 0x3f, 0x80, 0x7f]),
                    None,
                )
                .unwrap(),
            ),
        ),
    ];

    for (label, spec, child) in cases {
        let cols = vec![("v".to_string(), ColumnType::Vector(spec))];
        let schema = wide_schema(Kind::Node, &cols);
        let list: ArrayRef = Arc::new(FixedSizeListArray::new(
            spec.item_field(),
            spec.dim_i32(),
            child,
            None,
        ));
        let bytes = write_raw_node_parquet(schema, vec![list], 1).unwrap();
        let err = load_nodes(&Graph::default(), bytes, Origin::Part(0..1)).unwrap_err();
        assert_refused(err, "non-finite", label);
    }
}

#[test]
fn high_dim_4096_vector_passes_preflight_and_round_trips() {
    let dim = 4096usize;
    let nodes: Vec<Node> = (0..16i64)
        .map(|i| {
            let xs: Vec<f32> = (0..dim)
                .map(|d| ((i as usize + d) % 17) as f32 * 0.25)
                .collect();
            node(
                i,
                &[(
                    "emb",
                    Value::vector(VectorCoordKind::Float32, VectorCoords::from_f32(xs)),
                )],
            )
        })
        .collect();
    let ids: Vec<i64> = (0..16).collect();
    let cols = derive_columns(&ids, |id| {
        Some(Arc::clone(nodes[id as usize].properties_arc()))
    });
    assert_eq!(
        cols,
        vec![(
            "emb".to_string(),
            ColumnType::Vector(
                VectorColumn::new(VectorCoordKind::Float32, VectorFamily::F32, dim).unwrap(),
            )
        )]
    );
    let (bytes, ()) = with_wide_shard_writer(Kind::Node, &cols, MAX_FILE, |w| {
        w.write_rows(&node_wide_batch(&cols, &nodes)?)
    })
    .unwrap();
    let graph = Graph::default();
    load_nodes(&graph, bytes.to_vec(), Origin::Part(0..16)).unwrap();
    for i in 0..16 {
        assert_vector_bit_exact(
            graph
                .node_at(i, 1)
                .unwrap()
                .properties()
                .get("emb")
                .unwrap(),
            nodes[i as usize].properties().get("emb").unwrap(),
            "dim 4096",
        );
    }
}

#[test]
fn sliced_fixed_size_list_decodes_exact_rows_for_every_family() {
    // Exercises non-zero Arrow list offsets (as produced by `RecordBatch::slice`)
    // across all element encodings including FixedSizeBinary(2) for BFloat16.
    for (label, v0, _) in every_vector_shape() {
        let cols = derive_columns(&[0], |_| Some(props(&[("emb", v0.clone())])));
        let nodes = vec![node(0, &[]), node(1, &[("emb", v0.clone())]), node(2, &[])];
        let batch = node_wide_batch(&cols, &nodes).unwrap().slice(1, 2);
        let ColumnType::Vector(spec) = cols[0].1 else {
            panic!("expected vector column");
        };
        let col_idx = crate::codec::parquet::wide::reserved_width(Kind::Node);
        let vals = super::VectorValues::column(&batch, col_idx, spec).unwrap();
        assert_vector_bit_exact(&vals.value(0).unwrap().unwrap(), &v0, label);
        assert!(vals.value(1).unwrap().is_none(), "{label}");
        // Both carried and null vector slots charge the packed column width to
        // reflect the contiguous memory allocated in the Arrow FixedSizeList array.
        assert_eq!(vals.row_bytes(), spec.decoded_bytes(), "{label}");
    }
}
