//! Shared range- and equality-seek vocabulary (`RangeSeek`, `EqualityValues`)
//! and truth predicates (`cmp_holds`, `range_holds`).
//!
//! Lives at the `graph` level so neither `declared` nor `index_postings`
//! reaches into the other for the shared seek types and re-check predicates.

use std::sync::Arc;

use relate_core::Value;
use relate_ir::BinaryOp;

use crate::eval::{self, OrderingOperator};
use crate::group_key::GroupKey;

fn holds(value: &Value) -> bool {
    value.truthy() == Some(true)
}

/// Probe target for an equality (`=`) or membership (`IN`) seek.
#[derive(Clone, Debug)]
pub(crate) enum EqualityValues {
    /// Single-value `=` probe.
    One(Value),
    /// Shared `IN` list allocation; carries the `Arc` so [`Self::matches`]
    /// reuses `eval::member_of`'s statement-scoped membership index instead of
    /// scanning a bare slice per candidate.
    List(Arc<Vec<Value>>),
}

impl EqualityValues {
    pub(crate) fn as_slice(&self) -> &[Value] {
        match self {
            Self::One(v) => std::slice::from_ref(v),
            Self::List(xs) => xs.as_slice(),
        }
    }

    pub(crate) fn matches(&self, v: &Value) -> bool {
        match self {
            Self::One(b) => v.eq_non_null(b),
            Self::List(xs) => holds(&eval::member_of(v, xs)),
        }
    }

    fn indexable(&self) -> impl Iterator<Item = (&Value, GroupKey)> + '_ {
        self.as_slice()
            .iter()
            .filter_map(|v| GroupKey::for_equality_probe(v).map(|gk| (v, gk)))
    }

    pub(in crate::graph) fn indexable_values(&self) -> impl Iterator<Item = &Value> {
        self.indexable().map(|(v, _)| v)
    }

    pub(in crate::graph) fn posted_keys(&self) -> impl Iterator<Item = GroupKey> + '_ {
        self.indexable().map(|(_, gk)| gk)
    }
}

/// Equality/membership (`=` / `IN`) or validated ordered comparison against
/// one property.
#[derive(Clone, Debug)]
pub(crate) enum RangeSeek {
    Equals(EqualityValues),
    Cmp { op: OrderingOperator, bound: Value },
}

impl RangeSeek {
    pub(crate) fn eq(value: Value) -> Self {
        Self::Equals(EqualityValues::One(value))
    }

    pub(crate) fn in_list(list: Arc<Vec<Value>>) -> Self {
        Self::Equals(EqualityValues::List(list))
    }

    pub(crate) fn from_ordering(op: OrderingOperator, bound: Value) -> Self {
        Self::Cmp { op, bound }
    }

    pub(crate) fn cmp(op: BinaryOp, bound: Value) -> Option<Self> {
        Some(Self::from_ordering(eval::ordering_operator(op)?, bound))
    }
}

pub(in crate::graph) fn cmp_holds(v: &Value, op: OrderingOperator, bound: &Value) -> bool {
    holds(&eval::cmp_bool(v, bound, op.equality_allowed, op.pred))
}

pub(crate) fn range_holds(v: &Value, seek: &RangeSeek) -> bool {
    match seek {
        RangeSeek::Equals(values) => values.matches(v),
        RangeSeek::Cmp { op, bound } => cmp_holds(v, *op, bound),
    }
}
