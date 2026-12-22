//! LABS-645's generated-batch contracts. The filter's conjunct step is
//! exercised directly over generated columns — the private helpers the
//! `filter_chunk` orchestration reads — because the differential's
//! ground truth is the per-row evaluation itself (`binary` over every
//! slot), which no query-level fixture can state row by row.

use std::sync::Arc;

use proptest::collection::vec;
use proptest::prelude::*;

use super::*;
use crate::test_support::config_with_floor;

/// The comparison vocabulary the zone can decide (LABS-645): the six
/// operators over the typed kinds.
fn pred_op() -> BoxedStrategy<BinaryOp> {
    prop_oneof![
        Just(BinaryOp::Eq),
        Just(BinaryOp::Neq),
        Just(BinaryOp::Lt),
        Just(BinaryOp::Gt),
        Just(BinaryOp::Lte),
        Just(BinaryOp::Gte),
    ]
    .boxed()
}

/// A scalar bound from anywhere — matching kinds and mismatching
/// ones (the cross-kind rules), NaN included (the bound side's own
/// dead end: `binary` answers false or null for it, never true).
fn bound() -> BoxedStrategy<Value> {
    prop_oneof![
        4 => any::<i64>().prop_map(Value::Int),
        3 => prop_oneof![
            7 => any::<f64>().prop_filter("finite", |f| f.is_finite()),
            1 => Just(f64::NAN),
        ]
        .prop_map(Value::Float),
        3 => "[a-zäöü]{0,6}".prop_map(|s| Value::String(Arc::from(s))),
        2 => any::<bool>().prop_map(Value::Bool),
    ]
    .boxed()
}

/// One generated typed column — a single kind's values with nulls
/// weighted, so the one encoder claims a typed buffer (the zone's
/// subject). Floats carry NaN sometimes: the bounds-voiding rule
/// must be generated, not just pinned.
fn typed_column() -> BoxedStrategy<Vec<Value>> {
    prop_oneof![
        4 => vec(
            prop_oneof![
                1 => Just(Value::Null),
                6 => any::<i64>().prop_map(Value::Int),
            ],
            0..=48,
        ),
        3 => vec(
            prop_oneof![
                1 => Just(Value::Null),
                6 => prop_oneof![
                    7 => any::<f64>().prop_filter("finite", |f| f.is_finite()),
                    1 => Just(f64::NAN),
                ]
                .prop_map(Value::Float),
            ],
            0..=48,
        ),
        3 => vec(
            prop_oneof![
                1 => Just(Value::Null),
                6 => "[a-zäöü]{0,6}".prop_map(|s| Value::String(Arc::from(s))),
            ],
            0..=48,
        ),
        2 => vec(
            prop_oneof![
                1 => Just(Value::Null),
                6 => any::<bool>().prop_map(Value::Bool),
            ],
            0..=48,
        ),
    ]
    .boxed()
}

/// The ground truth: the full row-by-row filter — every non-null
/// slot through the shared `binary`, exactly what the per-row path
/// evaluates. The comparison operators cannot error (their `binary`
/// arms return values), so the expect states an invariant.
fn full_filter(values: &[Value], op: BinaryOp, bound: &Value) -> Vec<usize> {
    values
        .iter()
        .enumerate()
        .filter(|(_, value)| {
            !(*value).is_null()
                && binary_pure(None, op, (*value).clone(), bound.clone())
                    .expect("comparison operators cannot error")
                    .truthy()
                    == Some(true)
        })
        .map(|(row, _)| row)
        .collect()
}

proptest! {
    #![proptest_config(config_with_floor(1000))]

    /// The no-false-negative contract, 1000+ random batches: random
    /// data of every typed kind, random nulls, random comparison
    /// predicates over matching and mismatching bounds — the
    /// zone-skipped filter's output equals the full filter's,
    /// exactly.
    #[test]
    fn zone_skipped_filtering_equals_full_filtering(
        (values, op, bound) in (typed_column(), pred_op(), bound()),
    ) {
        let column = Column::from_values(&values);
        let zoned = apply_cmp(None, &column, op, &bound, (0..values.len()).collect())
            .expect("comparison operators cannot error");
        prop_assert_eq!(zoned, full_filter(&values, op, &bound));
    }
}

proptest! {
    #![proptest_config(config_with_floor(1000))]

    /// The null-presence fact's contract, 1000+ random batches:
    /// `IS NULL` over a column with no null slot provably empties
    /// the set, and every other case is the bitmap's own answer —
    /// equality with the full per-row filter.
    #[test]
    fn zone_null_skips_equal_full_filtering(
        (values, is_null) in (typed_column(), any::<bool>()),
    ) {
        let column = Column::from_values(&values);
        let zoned = apply_null(&column, is_null, (0..values.len()).collect());
        let full: Vec<usize> = values
            .iter()
            .enumerate()
            .filter(|(_, value)| value.is_null() == is_null)
            .map(|(row, _)| row)
            .collect();
        prop_assert_eq!(zoned, full);
    }
}
