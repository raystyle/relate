//! The value shapes the promoted-column choice classifies by (ADR-0534,
//! ADR-0864): the scalar shapes a column can carry, a key's flat-or-mixed
//! shape over a row set, and the null rule every counter shares.

use relate_core::Value;

/// The scalar value shapes a property column can carry. Every other value
/// has no scalar shape; [`ValueShape`](crate::ValueShape) adds the vector
/// shapes and the residual one on top of these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlatShape {
    Bool,
    Int,
    Float,
    Str,
}

impl FlatShape {
    /// The scalar value-to-shape mapping. `None`: any other value (list, map,
    /// temporal, vector, ...) or `Null`, which statistics treat as absent.
    pub fn of_value(value: &Value) -> Option<Self> {
        match value {
            Value::Bool(_) => Some(Self::Bool),
            Value::Int(_) => Some(Self::Int),
            Value::Float(_) => Some(Self::Float),
            Value::String(_) => Some(Self::Str),
            _ => None,
        }
    }
}

/// What one key's values look like over a set of rows: one flat shape, or
/// mixed (two flat shapes, or a value with none).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyShape<S = FlatShape> {
    Flat(S),
    Mixed,
}

/// Whether `value` counts toward its key's statistics. A null is the
/// column's own absent value: it neither counts toward presence nor blocks
/// promotion of the typed rows. The one home of that rule, for the writer's
/// row walk and every graph that keeps its own statistics.
pub fn counts_toward_stats(value: &Value) -> bool {
    !value.is_null()
}
