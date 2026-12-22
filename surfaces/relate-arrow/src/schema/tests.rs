use super::*;
use crate::test_support::{all_planned_variants, single_col_rows as rows_of};
use relate_model::value::IsoDuration;
use relate_model::VectorCoords;

#[test]
#[expect(
    clippy::approx_constant,
    reason = "3.14 is the literal under test, not an approximation of PI"
)]
fn test_infer_type() {
    assert_eq!(infer_type(&CypherValue::Bool(true)), DataType::Boolean);
    assert_eq!(infer_type(&CypherValue::Int(42)), DataType::Int64);
    assert_eq!(infer_type(&CypherValue::Float(3.14)), DataType::Float64);
    assert_eq!(
        infer_type(&CypherValue::Str("hello".into())),
        DataType::Utf8
    );
    assert_eq!(infer_type(&CypherValue::Null), DataType::Utf8);
}

#[test]
fn test_infer_schema() {
    let cols = vec!["name".to_string(), "age".to_string(), "active".to_string()];
    let sample = vec![
        CypherValue::Str("Alice".into()),
        CypherValue::Int(30),
        CypherValue::Bool(true),
    ];
    let schema = infer_schema(&cols, &sample);
    assert_eq!(schema.fields().len(), 3);
    assert_eq!(schema.field(0).data_type(), &DataType::Utf8);
    assert_eq!(schema.field(1).data_type(), &DataType::Int64);
    assert_eq!(schema.field(2).data_type(), &DataType::Boolean);
}

#[test]
fn test_string_schema() {
    let cols = vec!["a".to_string(), "b".to_string()];
    let schema = string_schema(&cols);
    assert_eq!(schema.fields().len(), 2);
    assert!(schema
        .fields()
        .iter()
        .all(|f| f.data_type() == &DataType::Utf8));
}

#[test]
fn null_first_does_not_force_null_column() {
    let rows = rows_of(
        "x",
        vec![CypherValue::Null, CypherValue::Int(1), CypherValue::Int(2)],
    );
    assert_eq!(infer_column_type("x", &rows), ColType::Int);
}

#[test]
fn int_then_float_promotes_to_float() {
    let rows = rows_of(
        "x",
        vec![
            CypherValue::Int(1),
            CypherValue::Float(2.5),
            CypherValue::Int(3),
        ],
    );
    assert_eq!(infer_column_type("x", &rows), ColType::Float);
}

#[test]
fn inexact_integer_mixes_fall_back_in_both_orders() {
    for i in [9_007_199_254_740_993, -9_007_199_254_740_993, i64::MAX] {
        let int = CypherValue::Int(i);
        let float = CypherValue::Float(2.5);
        assert_eq!(
            infer_column_type("x", &rows_of("x", vec![int.clone()])),
            ColType::Int
        );
        for values in [
            vec![CypherValue::Null, int.clone(), float.clone()],
            vec![float.clone(), CypherValue::Null, int],
        ] {
            assert_eq!(
                infer_column_type("x", &rows_of("x", values)),
                ColType::TypedJson
            );
        }
    }
    for i in [i64::MIN, 9_007_199_254_740_994] {
        assert_eq!(
            infer_column_type(
                "x",
                &rows_of("x", vec![CypherValue::Float(2.5), CypherValue::Int(i)])
            ),
            ColType::Float
        );
    }
}

#[test]
fn incompatible_mix_is_typed_json() {
    let rows = rows_of(
        "x",
        vec![CypherValue::Int(1), CypherValue::Str("two".into())],
    );
    assert_eq!(infer_column_type("x", &rows), ColType::TypedJson);
}

#[test]
fn homogeneous_composites_use_absorbing_typed_json() {
    let node = CypherValue::Node {
        id: 1,
        labels: vec![],
        properties: IndexMap::new(),
    };
    for composite in [
        CypherValue::List(vec![CypherValue::Int(1)]),
        CypherValue::Map(IndexMap::from([("x".into(), CypherValue::Int(1))])),
        CypherValue::Path {
            nodes: vec![node],
            relationships: vec![],
        },
    ] {
        assert_eq!(value_kind(&composite), ColType::TypedJson);
        let rows = rows_of(
            "x",
            vec![
                CypherValue::Null,
                composite.clone(),
                composite,
                CypherValue::Int(2),
            ],
        );
        assert_eq!(infer_column_type("x", &rows), ColType::TypedJson);
    }
    assert_eq!(
        infer_column_type(
            "x",
            &rows_of(
                "x",
                vec![
                    CypherValue::Int(1),
                    CypherValue::Str("two".into()),
                    CypherValue::Null,
                    CypherValue::Int(3),
                ],
            ),
        ),
        ColType::TypedJson
    );
}

#[test]
fn col_type_merge_is_identity_absorbing_and_promotes() {
    assert_eq!(merge(ColType::Null, ColType::Int), ColType::Int);
    assert_eq!(merge(ColType::Int, ColType::Null), ColType::Int);
    assert_eq!(merge(ColType::Int, ColType::Float), ColType::Float);
    assert_eq!(merge(ColType::Float, ColType::Int), ColType::Float);
    for kind in [ColType::Null, ColType::Int, ColType::Float, ColType::Node] {
        assert_eq!(merge(ColType::TypedJson, kind), ColType::TypedJson);
        assert_eq!(merge(kind, ColType::TypedJson), ColType::TypedJson);
    }
}

#[test]
fn out_of_native_range_temporals_use_typed_json() {
    let ancient = chrono::DateTime::parse_from_rfc3339("1500-01-01T12:34:56+02:00").unwrap();
    let outside = [
        CypherValue::DateTime(ancient, None),
        CypherValue::LocalDateTime(ancient.naive_local()),
        CypherValue::Duration(IsoDuration::new(i32::MAX as i64 + 1, 0, 0, 0)),
        CypherValue::Duration(IsoDuration::new(0, i32::MIN as i64 - 1, 0, 0)),
        CypherValue::Duration(IsoDuration::new(0, 0, i64::MAX, 0)),
    ];
    for value in outside {
        assert_eq!(value_kind(&value), ColType::TypedJson);
        assert_eq!(
            infer_column_type(
                "x",
                &rows_of("x", vec![CypherValue::Null, value, CypherValue::Int(1)]),
            ),
            ColType::TypedJson
        );
    }
}

#[test]
fn zoned_time_absorbs_unzoned_time_in_either_order() {
    let t = chrono::NaiveTime::from_hms_nano_opt(12, 34, 56, 789).unwrap();
    let plain = CypherValue::Time(t, None);
    let zoned = CypherValue::Time(t, Some(chrono::FixedOffset::east_opt(9000).unwrap()));
    assert_eq!(value_kind(&plain), ColType::Time);
    assert_eq!(value_kind(&zoned), ColType::TypedJson);
    for values in [
        vec![plain.clone(), CypherValue::Null, zoned.clone()],
        vec![zoned.clone(), plain.clone()],
    ] {
        assert_eq!(
            infer_column_type("x", &rows_of("x", values)),
            ColType::TypedJson
        );
    }
}

#[test]
fn native_datetime_requires_one_unnamed_minute_aligned_offset_across_all_rows() {
    let base = chrono::DateTime::parse_from_rfc3339("2024-03-14T12:34:56+02:30").unwrap();
    let other = chrono::DateTime::parse_from_rfc3339("2024-03-14T12:34:56-05:00").unwrap();
    let subminute = base.with_timezone(&chrono::FixedOffset::east_opt(1).unwrap());
    let plain = CypherValue::DateTime(base, None);
    let differing = CypherValue::DateTime(other, None);
    let named = CypherValue::DateTime(base, Some("Europe/Stockholm".into()));
    assert_eq!(value_kind(&plain), ColType::DateTime);
    assert_eq!(value_kind(&named), ColType::TypedJson);
    assert_eq!(
        value_kind(&CypherValue::DateTime(subminute, None)),
        ColType::TypedJson
    );
    assert_eq!(
        infer_column_type(
            "x",
            &rows_of("x", vec![CypherValue::Null, plain.clone(), plain.clone()]),
        ),
        ColType::DateTime
    );
    for values in [
        vec![plain.clone(), CypherValue::Null, differing.clone()],
        vec![differing, plain.clone()],
        vec![named.clone()],
        vec![plain.clone(), named],
        vec![plain, CypherValue::DateTime(subminute, None)],
    ] {
        assert_eq!(
            infer_column_type("x", &rows_of("x", values)),
            ColType::TypedJson
        );
    }
}

#[test]
fn inferred_datetime_offset_is_present_only_for_native_columns() {
    let plus = chrono::DateTime::parse_from_rfc3339("2024-03-14T12:34:56+02:30").unwrap();
    let minus = chrono::DateTime::parse_from_rfc3339("2024-03-14T12:34:56-05:00").unwrap();
    let mut native = rows_of(
        "dt",
        vec![CypherValue::Null, CypherValue::DateTime(plus, None)],
    );
    native.insert(0, IndexMap::new());
    native.push(IndexMap::from([(
        "dt".into(),
        CypherValue::DateTime(plus, None),
    )]));
    let inferred = infer_column("dt", &native);
    assert_eq!(inferred, InferredColumn::DateTime(*plus.offset()));
    assert_eq!(infer_column_type("dt", &native), inferred.col_type());

    for values in [
        vec![
            CypherValue::DateTime(plus, None),
            CypherValue::DateTime(minus, None),
        ],
        vec![CypherValue::DateTime(plus, Some("Europe/Stockholm".into()))],
        vec![CypherValue::DateTime(plus, None), CypherValue::Int(1)],
        vec![CypherValue::DateTime(
            plus.with_timezone(&chrono::FixedOffset::east_opt(1).unwrap()),
            None,
        )],
    ] {
        let inferred = infer_column("dt", &rows_of("dt", values));
        assert_eq!(inferred, InferredColumn::TypedJson);
    }
    let inferred = infer_column("dt", &rows_of("dt", vec![CypherValue::Null]));
    assert_eq!(inferred, InferredColumn::Null);
}

fn all_inferred_variants(plus: FixedOffset) -> Vec<InferredColumn> {
    let mut all: Vec<InferredColumn> = all_planned_variants(plus)
        .into_iter()
        .map(|v| v.map_spatial(SpatialSrid::Uniform))
        .collect();
    all.push(InferredColumn::Spatial(SpatialSrid::Conflicting {
        first: 7203,
        seen: 4326,
    }));
    all
}

#[test]
fn inferred_column_merge_laws() {
    let plus = FixedOffset::east_opt(2 * 3600 + 30 * 60).unwrap();
    for state in all_inferred_variants(plus) {
        assert_eq!(InferredColumn::Null.merge(state), state);
        assert_eq!(state.merge(InferredColumn::Null), state);
        assert_eq!(
            InferredColumn::TypedJson.merge(state),
            InferredColumn::TypedJson
        );
        assert_eq!(
            state.merge(InferredColumn::TypedJson),
            InferredColumn::TypedJson
        );
        assert_eq!(state.merge(state), state);
    }
}

#[test]
fn inferred_column_pairwise_transitions() {
    let plus = FixedOffset::east_opt(2 * 3600 + 30 * 60).unwrap();
    let minus = FixedOffset::west_opt(5 * 3600).unwrap();
    let vec_f32_2 = InferredColumn::Vector {
        coord: VectorCoordKind::Float32,
        dim: 2,
    };
    let vec_f64_2 = InferredColumn::Vector {
        coord: VectorCoordKind::Float64,
        dim: 2,
    };
    let vec_f32_3 = InferredColumn::Vector {
        coord: VectorCoordKind::Float32,
        dim: 3,
    };

    let cases = [
        (
            InferredColumn::ExactInt,
            InferredColumn::InexactInt,
            InferredColumn::InexactInt,
        ),
        (
            InferredColumn::InexactInt,
            InferredColumn::ExactInt,
            InferredColumn::InexactInt,
        ),
        (
            InferredColumn::ExactInt,
            InferredColumn::Float,
            InferredColumn::Float,
        ),
        (
            InferredColumn::Float,
            InferredColumn::ExactInt,
            InferredColumn::Float,
        ),
        (
            InferredColumn::InexactInt,
            InferredColumn::Float,
            InferredColumn::TypedJson,
        ),
        (
            InferredColumn::Float,
            InferredColumn::InexactInt,
            InferredColumn::TypedJson,
        ),
        (
            InferredColumn::DateTime(plus),
            InferredColumn::DateTime(minus),
            InferredColumn::TypedJson,
        ),
        (
            InferredColumn::DateTime(plus),
            InferredColumn::LocalDateTime,
            InferredColumn::TypedJson,
        ),
        (
            InferredColumn::Spatial(SpatialSrid::Uniform(7203)),
            InferredColumn::Spatial(SpatialSrid::Uniform(4326)),
            InferredColumn::Spatial(SpatialSrid::Conflicting {
                first: 7203,
                seen: 4326,
            }),
        ),
        (
            InferredColumn::Spatial(SpatialSrid::Conflicting {
                first: 7203,
                seen: 4326,
            }),
            InferredColumn::Spatial(SpatialSrid::Uniform(4979)),
            InferredColumn::Spatial(SpatialSrid::Conflicting {
                first: 7203,
                seen: 4326,
            }),
        ),
        (vec_f32_2, vec_f64_2, InferredColumn::TypedJson),
        (vec_f32_2, vec_f32_3, InferredColumn::TypedJson),
        (
            InferredColumn::Bool,
            InferredColumn::ExactInt,
            InferredColumn::TypedJson,
        ),
        (
            InferredColumn::Node,
            InferredColumn::Relationship,
            InferredColumn::TypedJson,
        ),
    ];
    for (left, right, expected) in cases {
        assert_eq!(left.merge(right), expected);
    }
}

#[test]
fn infer_column_folds_empty_and_inexact_int_sequences() {
    assert_eq!(infer_column("x", &[]), InferredColumn::Null);
    assert_eq!(
        infer_column(
            "x",
            &rows_of(
                "x",
                vec![
                    CypherValue::Int(1),
                    CypherValue::Int(i64::MAX),
                    CypherValue::Int(2),
                ],
            ),
        ),
        InferredColumn::InexactInt
    );
    assert_eq!(
        infer_column(
            "x",
            &rows_of(
                "x",
                vec![
                    CypherValue::Int(1),
                    CypherValue::Int(i64::MAX),
                    CypherValue::Float(1.5),
                ],
            ),
        ),
        InferredColumn::TypedJson
    );
}

fn f32_vector(xs: Vec<f64>) -> CypherValue {
    CypherValue::vector(
        VectorCoordKind::Float32,
        VectorCoords::from_f32(xs.into_iter().map(|x| x as f32).collect::<Vec<_>>()),
    )
}

#[test]
fn vectors_same_shape_merge() {
    let v = f32_vector;
    let rows = rows_of("x", vec![v(vec![1.0, 2.0]), v(vec![3.0, 4.0])]);
    assert_eq!(
        infer_column_type("x", &rows),
        ColType::Vector {
            coord: VectorCoordKind::Float32,
            dim: 2
        }
    );
}

#[test]
fn vectors_different_dim_are_typed_json() {
    let v = f32_vector;
    let rows = rows_of("x", vec![v(vec![1.0, 2.0]), v(vec![3.0, 4.0, 5.0])]);
    assert_eq!(infer_column_type("x", &rows), ColType::TypedJson);
}

#[test]
fn spatial_point_and_geometry_merge() {
    use relate_model::value::{GeometryValue, PointValue};
    let rows = rows_of(
        "g",
        vec![
            CypherValue::Point(PointValue::cartesian_2d(1.0, 2.0)),
            CypherValue::Geometry(GeometryValue::LineString {
                coordinates: vec![[0.0, 0.0], [1.0, 1.0]],
                srid: 7203,
            }),
        ],
    );
    assert_eq!(infer_column_type("g", &rows), ColType::Spatial);
    assert_eq!(
        infer_column("g", &rows),
        InferredColumn::Spatial(SpatialSrid::Uniform(7203))
    );
}

#[test]
fn three_dimensional_point_absorbs_spatial_and_null_rows() {
    use relate_model::value::{GeometryValue, PointValue};
    let point_3d = CypherValue::Point(PointValue::cartesian_3d(1.0, 2.0, 3.0));
    assert_eq!(value_kind(&point_3d), ColType::TypedJson);
    for values in [
        vec![point_3d.clone()],
        vec![
            CypherValue::Point(PointValue::cartesian_2d(1.0, 2.0)),
            point_3d.clone(),
        ],
        vec![
            point_3d,
            CypherValue::Null,
            CypherValue::Geometry(GeometryValue::LineString {
                coordinates: vec![[1.0, 2.0]],
                srid: 7203,
            }),
        ],
    ] {
        assert_eq!(
            infer_column_type("g", &rows_of("g", values)),
            ColType::TypedJson
        );
    }
}

#[test]
fn all_null_column_is_null_kind() {
    let rows = rows_of("x", vec![CypherValue::Null, CypherValue::Null]);
    assert_eq!(infer_column_type("x", &rows), ColType::Null);
}
