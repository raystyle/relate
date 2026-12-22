//! The exact property counts a graph may hand the checkpoint writer
//! (ADR-0864): per entity kind, the row count and, per property key, how
//! many rows carry a non-null value of each value shape. The promoted-column
//! choice of a checkpoint reads them; a graph that keeps them answers
//! [`GraphExport::global_property_counts`](crate::GraphExport), and a graph
//! that does not is walked row by row through [`GlobalCounts::observe_row`],
//! so the stored schema never depends on which route ran.

use std::collections::BTreeMap;

use relate_core::Value;
use relate_model::{VectorCoordKind, VectorFamily};

use crate::promoted::{counts_toward_stats, FlatShape, KeyShape};

/// What a non-null property value looks like to the promoted-column choice:
/// the four scalar column shapes, a vector with its own element family and
/// dimension (a vector column is fixed-size, so two dimensions are two
/// shapes), or a value with no column shape at all. The one classifier of
/// the engine's counters and of the writer's walk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueShape {
    Bool,
    Int,
    Float,
    Str,
    Vector {
        coord: VectorCoordKind,
        family: VectorFamily,
        dim: usize,
    },
    /// A list, map, temporal, spatial or malformed-vector value: it stays in
    /// the residual column, and a key that carries one is mixed.
    Other,
}

impl ValueShape {
    /// The shape of `value`; `None` for `Null`, which counts as absent
    /// ([`counts_toward_stats`]).
    pub fn of_value(value: &Value) -> Option<Self> {
        if !counts_toward_stats(value) {
            return None;
        }
        Some(match (FlatShape::of_value(value), value) {
            (Some(scalar), _) => Self::from(scalar),
            // A stored vector conforms to its kind by construction
            // (ADR-0706): classifying it reads its kind, family and
            // dimension, never its coordinates, so a write pays nothing per
            // coordinate.
            (None, Value::Vector { coord, coords }) => Self::Vector {
                coord: *coord,
                family: coords.family(),
                dim: coords.len(),
            },
            (None, _) => Self::Other,
        })
    }
}

impl From<FlatShape> for ValueShape {
    fn from(shape: FlatShape) -> Self {
        match shape {
            FlatShape::Bool => Self::Bool,
            FlatShape::Int => Self::Int,
            FlatShape::Float => Self::Float,
            FlatShape::Str => Self::Str,
        }
    }
}

/// How many rows carry a non-null value of each [`ValueShape`] under one
/// key. A key has a handful of shapes at most, so the counts are a small
/// vector, and an entry is dropped when its count reaches zero.
#[derive(Clone, Debug, Default)]
pub struct KeyCounts {
    shapes: Vec<(ValueShape, u64)>,
}

impl KeyCounts {
    /// One more row carrying a `shape` value.
    pub fn add(&mut self, shape: ValueShape) {
        match self.shapes.iter_mut().find(|(have, _)| *have == shape) {
            Some((_, count)) => {
                *count = count
                    .checked_add(1)
                    .expect("count overflow: a key count past u64 is a broken store");
            }
            None => self.shapes.push((shape, 1)),
        }
    }

    /// One fewer row carrying a `shape` value. `false` when no such row was
    /// counted: the counters have drifted from the rows, which the caller
    /// treats as the defect it is.
    #[must_use]
    pub fn remove(&mut self, shape: ValueShape) -> bool {
        let Some(at) = self.shapes.iter().position(|(have, _)| *have == shape) else {
            return false;
        };
        let (_, count) = &mut self.shapes[at];
        *count -= 1;
        if *count == 0 {
            self.shapes.swap_remove(at);
        }
        true
    }

    /// Fold another key's counts in, by summing.
    pub fn merge(&mut self, other: &KeyCounts) {
        for &(shape, count) in &other.shapes {
            match self.shapes.iter_mut().find(|(have, _)| *have == shape) {
                Some((_, mine)) => {
                    *mine = mine
                        .checked_add(count)
                        .expect("count overflow: a merged key count past u64 is a broken store");
                }
                None => self.shapes.push((shape, count)),
            }
        }
    }

    /// Take `other`'s counts out again, by subtracting: the inverse of
    /// [`Self::merge`]. `false` when `other` holds more rows of a shape than
    /// were counted — the counters have drifted from the rows.
    #[must_use]
    pub fn subtract(&mut self, other: &KeyCounts) -> bool {
        // Validate every shape first, so a `false` leaves `self` untouched.
        let covered = other.shapes.iter().all(|(shape, count)| {
            self.shapes
                .iter()
                .any(|(have, mine)| have == shape && mine >= count)
        });
        if !covered {
            return false;
        }
        for &(shape, count) in &other.shapes {
            let at = self
                .shapes
                .iter()
                .position(|(have, _)| *have == shape)
                .expect("validated above");
            self.shapes[at].1 -= count;
            if self.shapes[at].1 == 0 {
                self.shapes.swap_remove(at);
            }
        }
        true
    }

    /// The shapes carried and the rows carrying each.
    pub fn shapes(&self) -> impl Iterator<Item = (ValueShape, u64)> + '_ {
        self.shapes.iter().copied()
    }

    /// Whether no row carries a value under the key.
    pub fn is_empty(&self) -> bool {
        self.shapes.is_empty()
    }

    /// The rows holding a non-null value.
    pub fn non_null(&self) -> u64 {
        self.shapes.iter().map(|(_, count)| count).sum()
    }

    /// The key's shape over its rows: one flat column shape, or mixed — two
    /// shapes, or a value with no column shape. The same answer the
    /// writer's row walk reaches by folding the rows one at a time.
    pub fn shape(&self) -> KeyShape<ValueShape> {
        match self.shapes.as_slice() {
            [(shape, _)] if *shape != ValueShape::Other => KeyShape::Flat(*shape),
            _ => KeyShape::Mixed,
        }
    }
}

impl PartialEq for KeyCounts {
    /// Order-insensitive: the same shapes with the same counts.
    fn eq(&self, other: &Self) -> bool {
        self.shapes.len() == other.shapes.len()
            && self.shapes.iter().all(|entry| other.shapes.contains(entry))
    }
}

impl Eq for KeyCounts {}

/// The counts of one entity kind: its rows and, per property key name, the
/// [`KeyCounts`] of the rows that carry the key.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GlobalCounts {
    pub rows: u64,
    pub keys: BTreeMap<String, KeyCounts>,
}

impl GlobalCounts {
    /// Fold another row set's counts in, by summing: a walk split over
    /// chunks of ids merges its partial counts through this.
    pub fn merge(&mut self, other: &GlobalCounts) {
        self.rows = self
            .rows
            .checked_add(other.rows)
            .expect("count overflow: a merged row count past u64 is a broken store");
        for (key, counts) in &other.keys {
            self.keys.entry(key.clone()).or_default().merge(counts);
        }
    }

    /// Fold one row's `props` in: the row, and each non-null value under its
    /// key. This is the walk a graph without counters runs over every row of
    /// a kind, and the reference the engine's counters are tested against.
    pub fn observe_row<'a>(&mut self, props: impl IntoIterator<Item = (&'a String, &'a Value)>) {
        self.rows += 1;
        for (key, value) in props {
            let Some(shape) = ValueShape::of_value(value) else {
                continue;
            };
            match self.keys.get_mut(key.as_str()) {
                Some(counts) => counts.add(shape),
                None => {
                    let mut counts = KeyCounts::default();
                    counts.add(shape);
                    self.keys.insert(key.clone(), counts);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use relate_model::VectorCoords;

    use super::*;

    fn row(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect()
    }

    #[test]
    fn a_null_has_no_shape_and_a_list_has_the_residual_shape() {
        assert_eq!(ValueShape::of_value(&Value::Null), None);
        assert_eq!(
            ValueShape::of_value(&Value::List(Arc::new(vec![Value::Int(1)]))),
            Some(ValueShape::Other)
        );
        assert_eq!(ValueShape::of_value(&Value::Int(1)), Some(ValueShape::Int));
    }

    #[test]
    fn a_vector_is_classified_by_kind_family_and_dimension() {
        let two = Value::Vector {
            coord: VectorCoordKind::Float32,
            coords: VectorCoords::F32(Arc::from(vec![1.0f32, 2.0])),
        };
        let three = Value::Vector {
            coord: VectorCoordKind::Float32,
            coords: VectorCoords::F32(Arc::from(vec![1.0f32, 2.0, 3.0])),
        };
        let (a, b) = (
            ValueShape::of_value(&two).unwrap(),
            ValueShape::of_value(&three).unwrap(),
        );
        assert_ne!(a, b, "two dimensions are two column shapes");
        assert!(matches!(a, ValueShape::Vector { dim: 2, .. }));
    }

    #[test]
    fn the_walk_counts_rows_non_nulls_and_shapes() {
        let mut counts = GlobalCounts::default();
        counts.observe_row(row(&[("a", Value::Int(1)), ("b", Value::Null)]).iter());
        counts.observe_row(row(&[("a", Value::Int(2)), ("b", Value::Int(3))]).iter());
        counts.observe_row(row(&[("a", Value::String("x".into()))]).iter());
        assert_eq!(counts.rows, 3);
        assert_eq!(counts.keys["a"].non_null(), 3);
        assert_eq!(
            counts.keys["a"].shape(),
            KeyShape::Mixed,
            "an int and a string"
        );
        assert_eq!(counts.keys["b"].non_null(), 1, "a null is absent");
        assert_eq!(counts.keys["b"].shape(), KeyShape::Flat(ValueShape::Int));
    }

    #[test]
    fn removing_the_odd_shape_unmixes_the_key_like_a_walk_would() {
        let mut counts = KeyCounts::default();
        counts.add(ValueShape::Int);
        counts.add(ValueShape::Str);
        assert_eq!(counts.shape(), KeyShape::Mixed);
        assert!(counts.remove(ValueShape::Str));
        assert_eq!(counts.shape(), KeyShape::Flat(ValueShape::Int));
        assert!(!counts.remove(ValueShape::Str), "nothing left to remove");
        assert!(counts.remove(ValueShape::Int));
        assert!(counts.is_empty());
    }

    #[test]
    fn merged_partial_walks_equal_one_walk() {
        let rows = [
            row(&[("a", Value::Int(1)), ("b", Value::Null)]),
            row(&[("a", string_value("x"))]),
            row(&[("b", Value::Int(3))]),
        ];
        let mut whole = GlobalCounts::default();
        rows.iter().for_each(|r| whole.observe_row(r.iter()));
        let (mut left, mut right) = (GlobalCounts::default(), GlobalCounts::default());
        left.observe_row(rows[0].iter());
        rows[1..].iter().for_each(|r| right.observe_row(r.iter()));
        left.merge(&right);
        assert_eq!(left, whole);
    }

    fn string_value(text: &str) -> Value {
        Value::String(text.into())
    }

    #[test]
    fn a_key_with_a_residual_value_is_mixed_even_alone() {
        let mut counts = KeyCounts::default();
        counts.add(ValueShape::Other);
        assert_eq!(counts.shape(), KeyShape::Mixed);
    }

    #[test]
    fn subtract_is_the_inverse_of_merge_and_refuses_to_go_below_zero() {
        let mut a = KeyCounts::default();
        a.add(ValueShape::Int);
        a.add(ValueShape::Int);
        a.add(ValueShape::Str);
        let mut part = KeyCounts::default();
        part.add(ValueShape::Int);
        part.add(ValueShape::Str);
        assert!(a.subtract(&part));
        let mut expect = KeyCounts::default();
        expect.add(ValueShape::Int);
        assert_eq!(a, expect, "the drained shape's entry is gone");
        assert!(
            !a.subtract(&part),
            "a second subtraction has nothing to take"
        );
    }

    #[test]
    fn equality_ignores_shape_order() {
        let mut a = KeyCounts::default();
        a.add(ValueShape::Int);
        a.add(ValueShape::Str);
        let mut b = KeyCounts::default();
        b.add(ValueShape::Str);
        b.add(ValueShape::Int);
        assert_eq!(a, b);
    }
}
