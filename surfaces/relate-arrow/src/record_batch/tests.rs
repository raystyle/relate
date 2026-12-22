use super::*;

fn one_col(col: &str, vals: Vec<CypherValue>) -> (Vec<String>, Vec<IndexMap<String, CypherValue>>) {
    (
        vec![col.to_string()],
        crate::test_support::single_col_rows(col, vals),
    )
}

fn make_rows() -> Vec<IndexMap<String, CypherValue>> {
    let mut row1 = IndexMap::new();
    row1.insert("name".to_string(), CypherValue::Str("Alice".into()));
    row1.insert("age".to_string(), CypherValue::Int(30));
    row1.insert("active".to_string(), CypherValue::Bool(true));

    let mut row2 = IndexMap::new();
    row2.insert("name".to_string(), CypherValue::Str("Bob".into()));
    row2.insert("age".to_string(), CypherValue::Int(25));
    row2.insert("active".to_string(), CypherValue::Bool(false));

    vec![row1, row2]
}

#[path = "tests/composite_graph.rs"]
mod composite_graph;
#[path = "tests/scalar_temporal.rs"]
mod scalar_temporal;
#[path = "tests/spatial.rs"]
mod spatial;
#[path = "tests/vector.rs"]
mod vector;

#[test]
fn plan_columns_carries_inferred_state_variants() {
    use relate_model::value::PointValue;
    use relate_model::VectorCoords;

    let plus = chrono::DateTime::parse_from_rfc3339("2024-03-14T12:34:56+02:30").unwrap();
    let minus = chrono::DateTime::parse_from_rfc3339("2024-03-14T12:34:56-05:00").unwrap();
    let cases = [
        (vec![CypherValue::Null], PlannedColumn::Null),
        (
            vec![CypherValue::Int(42), CypherValue::Float(1.5)],
            PlannedColumn::Float,
        ),
        (
            vec![CypherValue::Int(i64::MAX), CypherValue::Float(1.5)],
            PlannedColumn::TypedJson,
        ),
        (
            vec![CypherValue::Int(i64::MAX), CypherValue::Int(1)],
            PlannedColumn::InexactInt,
        ),
        (
            vec![CypherValue::DateTime(plus, None), CypherValue::Null],
            PlannedColumn::DateTime(*plus.offset()),
        ),
        (
            vec![
                CypherValue::DateTime(plus, None),
                CypherValue::DateTime(minus, None),
            ],
            PlannedColumn::TypedJson,
        ),
        (
            vec![CypherValue::Point(PointValue::cartesian_2d(1.0, 2.0))],
            PlannedColumn::Spatial(7203),
        ),
        (
            vec![CypherValue::vector(
                VectorCoordKind::Float32,
                VectorCoords::from_f32(vec![1.0, 2.0]),
            )],
            PlannedColumn::Vector {
                coord: VectorCoordKind::Float32,
                dim: 2,
            },
        ),
    ];

    for (values, expected) in cases {
        let (cols, rows) = one_col("c", values);
        assert_eq!(plan_columns(&cols, &rows).unwrap()[0].kind, expected);
    }
}

#[test]
fn plan_columns_rejects_conflicting_spatial_srids() {
    use relate_model::value::PointValue;

    let (cols, rows) = one_col(
        "loc",
        vec![
            CypherValue::Point(PointValue::cartesian_2d(1.0, 2.0)),
            CypherValue::Point(PointValue::wgs84_2d(1.0, 2.0)),
        ],
    );
    let err = plan_columns(&cols, &rows).unwrap_err();
    assert!(matches!(err, ArrowError::InvalidArgumentError(_)));
    assert!(
        err.to_string().contains("conflicting spatial SRIDs"),
        "{err}"
    );
}

#[test]
fn plan_columns_rejects_vector_child_budget_overflow() {
    let err = check_vector_child_budget("v", MAX_VECTOR_CHILD_ELEMENTS, 2).unwrap_err();
    assert!(matches!(err, ArrowError::InvalidArgumentError(_)));
}

#[test]
fn build_column_rejects_mismatched_present_cells() {
    let (cols, rows) = one_col("x", vec![CypherValue::List(vec![])]);
    let offset = FixedOffset::east_opt(0).unwrap();
    for kind in crate::test_support::all_planned_variants(offset) {
        if matches!(kind, PlannedColumn::Null | PlannedColumn::TypedJson) {
            continue;
        }
        let err = build_column(
            &ColPlan {
                name: cols[0].clone(),
                kind,
            },
            &rows,
            0,
        )
        .unwrap_err();
        assert!(matches!(err, ArrowError::InvalidArgumentError(_)));
        assert!(err.to_string().contains("column 'x' row 0"), "{err}");
    }
}
