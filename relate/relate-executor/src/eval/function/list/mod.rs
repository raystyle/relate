//! List and collection builtins: `head`/`last`/`tail`/`reverse`, `range`,
//! `size`/`cardinality`/`length`/`isEmpty`, and the `coll.*` wrappers over
//! the `eval::collection` helpers.

use std::collections::BTreeMap;
use std::sync::Arc;

use relate_core::{
    builtin_arity, expected_type_detail, integer_args, value_type_name, Error, ErrorKind, Result,
    Value, FUNCTION_REQUIRES_ONE_ARGUMENT, LENGTH_REQUIRES_A_PATH,
};
use relate_ir::{Expr, QuantifierKind};

use crate::exec::{eval_shortest, ShortestAsk};
use crate::overlay::ExecGraph;
use crate::row::Row;

use super::super::collection::{
    collection_distinct, collection_extreme, collection_flatten, collection_has,
    collection_index_of, collection_insert, collection_remove, collection_sort, collection_zip,
};
use super::super::{into_items, Extreme};

/// `length()` accepts only a path (or null): live Neo4j 2026.10.1
/// resolves the signature at compile time, so a string or list is
/// rejected like any other non-path value. Same message as the planner
/// rule (`function_meta::rule_length_non_path_literal`); the form row
/// and the tests end here — the body is the one spelling.
fn path_length(vals: Vec<Value>) -> Result<Value> {
    unary_arg("length", vals, |value| match value {
        Value::Path(p) => Ok(Value::Int(p.rels.len() as i64)),
        _ => Err(Error::invalid_argument_type(LENGTH_REQUIRES_A_PATH)),
    })
}

/// `length()`'s form row: a lone `shortestPath()` argument lowers
/// straight to the shortest-path kernel (its length is the kernel's own
/// answer, never a path value) — the slice pattern deciding arity and
/// shape in one — and anything else (a different argument, more or
/// fewer of them) evaluates through the shared argument site and the
/// path-length body, so the dispatcher keeps one resolve-then-dispatch
/// flow with no per-name special case. The `all: false` the guard
/// selects is the kernel parameter's own fact — the same spelling, one
/// decision — and `allShortestPaths` stays on the delegate path.
pub(super) fn length_form(
    graph: &ExecGraph<'_>,
    row: &Row,
    params: &BTreeMap<String, Value>,
    args: &[Expr],
) -> Result<Value> {
    match args {
        [Expr::ShortestPath {
            all: false, path, ..
        }] => eval_shortest(graph, row, params, path, ShortestAsk::OneLength),
        _ => path_length(super::eval_args(graph, row, params, args)?),
    }
}

/// The wrong-argument-type error of the list builtins (`22N01`): the one
/// shared sentence (see `relate_core::expected_type_detail`) in the
/// typed argument-error channel.
fn expected_type_error(expected: &str, value: &Value) -> Error {
    Error::invalid_argument_type_expected(expected, &value_type_name(value))
}

/// The shared unary-argument preamble of every list builtin that takes
/// exactly one argument — `size`, `isEmpty`, `head`, `last`, `tail`,
/// `reverse`, and the one-argument `coll.*` functions (`coll.sort`,
/// `coll.min`, `coll.max`, `coll.distinct`). Anything but exactly one
/// argument is the arity error the name's core contract spells — the
/// direction-split sentence for the names the reference server answers
/// that way (`tail`, `size`), the shared one-argument detail for every
/// other name (the planner's `FUNCTION_META` row owns the user-facing
/// rejection; this is the backstop for callers that reach the executor
/// without a plan-time check) — extra
/// arguments are rejected, never truncated to the first; a null argument
/// propagates null; and every other value is `f`'s to judge — each builtin
/// matches only the present, non-null value and owns its own wrong-type
/// rejection. `length` and `cardinality` ride it too; the planner's
/// `FUNCTION_META` carries the matching one-argument arity row for each.
fn unary_arg(
    name: &str,
    vals: Vec<Value>,
    f: impl FnOnce(Value) -> Result<Value>,
) -> Result<Value> {
    // The arity detail the name's core contract spells for the supplied
    // count — the shared one-argument detail for a name no contract
    // carries. The count saturates at two: the direction (too few or
    // too many) is the sentence's only variable.
    let arity_detail = |count: usize| {
        builtin_arity(name)
            .and_then(|contract| contract.violation(count))
            .unwrap_or(FUNCTION_REQUIRES_ONE_ARGUMENT)
    };
    let mut vals = vals.into_iter();
    match (vals.next(), vals.next()) {
        (Some(Value::Null), None) => Ok(Value::Null),
        (Some(value), None) => f(value),
        (first, second) => {
            let count = usize::from(first.is_some()) + usize::from(second.is_some());
            Err(Error::invalid_number_of_arguments(arity_detail(count)))
        }
    }
}

/// `size()`: STRING, LIST or VECTOR only. A MAP is not a sized collection
/// in Neo4j (use `cardinality()`), so it raises the `22N27` invalid-type
/// error instead of counting keys; a PATH points at `length()`.
pub(super) fn bi_size(_graph: &ExecGraph<'_>, n: &str, vals: Vec<Value>) -> Result<Value> {
    unary_arg(n, vals, |value| match value {
        Value::List(xs) => Ok(Value::Int(xs.len() as i64)),
        Value::String(s) => Ok(Value::Int(s.chars().count() as i64)),
        Value::Vector { coords, .. } => Ok(Value::Int(coords.len() as i64)),
        // A byte array is a list of integers to Neo4j (ADR-0915): its length.
        Value::Bytes(b) => Ok(Value::Int(b.len() as i64)),
        Value::Path(_) => Err(Error::invalid_argument_value("size() on paths")),
        other => {
            // Same sentence as the 22N01 family, in size()'s legacy
            // `InvalidArgumentValue` class — the class is what the corpus
            // pins, the sentence is shared.
            Err(Error::invalid_argument_value(expected_type_detail(
                "LIST<ANY>, STRING or VECTOR",
                &value_type_name(&other),
            )))
        }
    })
}

/// `isEmpty()`: true for an empty LIST, MAP or STRING, false otherwise,
/// null-in-null-out. Graph values are rejected like every other type —
/// Neo4j reports them as an invalid argument rather than as false.
pub(super) fn bi_isempty(_graph: &ExecGraph<'_>, n: &str, vals: Vec<Value>) -> Result<Value> {
    unary_arg(n, vals, |value| match value {
        Value::List(xs) => Ok(Value::Bool(xs.is_empty())),
        Value::Map(m) => Ok(Value::Bool(m.is_empty())),
        Value::String(s) => Ok(Value::Bool(s.is_empty())),
        other => Err(expected_type_error("STRING, LIST or MAP", &other)),
    })
}

pub(super) fn bi_head(_graph: &ExecGraph<'_>, n: &str, vals: Vec<Value>) -> Result<Value> {
    unary_arg(n, vals, |value| match value {
        Value::List(xs) => Ok(xs.first().cloned().unwrap_or(Value::Null)),
        other => Err(expected_type_error("LIST<ANY>", &other)),
    })
}

pub(super) fn bi_last(_graph: &ExecGraph<'_>, n: &str, vals: Vec<Value>) -> Result<Value> {
    unary_arg(n, vals, |value| match value {
        Value::List(xs) => Ok(xs.last().cloned().unwrap_or(Value::Null)),
        other => Err(expected_type_error("LIST<ANY>", &other)),
    })
}

pub(super) fn bi_tail(_graph: &ExecGraph<'_>, n: &str, vals: Vec<Value>) -> Result<Value> {
    unary_arg(n, vals, |value| match value {
        // `into_items` owns the owned-vs-shared split: a unique list moves
        // its tail elements out, a shared one clones only the tail, and an
        // empty list falls out of `skip(1)`.
        Value::List(xs) => Ok(Value::List(
            into_items(xs).skip(1).collect::<Vec<_>>().into(),
        )),
        other => Err(expected_type_error("LIST<ANY>", &other)),
    })
}

pub(super) fn bi_reverse(_graph: &ExecGraph<'_>, n: &str, vals: Vec<Value>) -> Result<Value> {
    unary_arg(n, vals, |value| match value {
        Value::List(xs) => {
            let mut o = Arc::unwrap_or_clone(xs);
            o.reverse();
            Ok(Value::List(o.into()))
        }
        Value::String(s) => Ok(Value::String(s.chars().rev().collect::<String>().into())),
        other => Err(expected_type_error("STRING or LIST<ANY>", &other)),
    })
}

pub(super) fn bi_cardinality(_graph: &ExecGraph<'_>, n: &str, vals: Vec<Value>) -> Result<Value> {
    unary_arg(n, vals, |value| match value {
        Value::List(xs) => Ok(Value::Int(xs.len() as i64)),
        Value::Map(m) => Ok(Value::Int(m.len() as i64)),
        Value::Path(p) => Ok(Value::Int((p.nodes.len() + p.rels.len()) as i64)),
        _ => Err(Error::ty("CARDINALITY() requires a list, path, or map")),
    })
}

/// A resolved `range(start, end[, step])` call: the exact element count and
/// the walk that yields the elements, with no list built. `range()` builds
/// its list from this plan and `UNWIND range(...)` walks it row by row, so
/// the two read one argument contract and one size computation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RangePlan {
    start: i64,
    step: i64,
    size: i64,
}

/// The elements of a [`RangePlan`], one at a time. In range by construction
/// (the size is exact); the advance is checked anyway so an extreme input
/// errors honestly instead of wrapping or looping forever.
#[derive(Clone, Debug)]
pub(crate) struct RangeValues {
    next: i64,
    step: i64,
    remaining: i64,
}

/// The plan's count spelling both readers share ([`RangePlan::len`],
/// [`RangeValues::remaining`]): an exact element count is non-negative by
/// construction (the plan's size is), so the only refusal is the width
/// conversion to this platform's `usize` — never a fabricated unbounded
/// fallback at a caller.
fn count_to_usize(count: i64) -> Result<usize> {
    usize::try_from(count).map_err(|_| Error::ty("integer out of range"))
}

impl RangePlan {
    /// The element count as a `usize`, or the arithmetic-overflow error when
    /// it does not fit this platform's address space.
    pub(crate) fn len(&self) -> Result<usize> {
        count_to_usize(self.size)
    }

    /// The walk over the plan's elements.
    pub(crate) fn values(self) -> RangeValues {
        RangeValues {
            next: self.start,
            step: self.step,
            remaining: self.size,
        }
    }
}

impl RangeValues {
    /// Elements not yet yielded, as the plan's own count spelling
    /// ([`count_to_usize`], shared with [`RangePlan::len`]).
    pub(crate) fn remaining(&self) -> Result<usize> {
        count_to_usize(self.remaining)
    }
}

impl Iterator for RangeValues {
    type Item = Result<Value>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.remaining <= 0 {
            return None;
        }
        let value = Value::Int(self.next);
        self.remaining -= 1;
        if self.remaining > 0 {
            match self.next.checked_add(self.step) {
                Some(next) => self.next = next,
                None => {
                    self.remaining = 0;
                    return Some(Err(Error::ty("integer out of range")));
                }
            }
        }
        Some(Ok(value))
    }
}

/// Resolve `range()`'s arguments: the ADR-0175 conversions and the size
/// computation, with no allocation.
pub(crate) fn range_plan(vals: &[Value]) -> Result<RangePlan> {
    // ADR-0175: a float argument converts with Java `(long)`-cast
    // semantics (truncate toward zero, NaN → 0, ±Infinity and
    // out-of-range saturate at the i64 limits); every non-numeric
    // argument stays a type error.
    let int_arg_or_type_error = |v: Option<&Value>, detail: &str| {
        v.and_then(super::super::numeric::int_arg)
            .ok_or_else(|| Error::invalid_argument_type(detail))
    };
    let start = int_arg_or_type_error(vals.first(), integer_args::RANGE_START.type_error)?;
    let end = int_arg_or_type_error(vals.get(1), integer_args::RANGE_END.type_error)?;
    let step = if vals.len() >= 3 {
        int_arg_or_type_error(vals.get(2), integer_args::RANGE_STEP.type_error)?
    } else {
        1
    };
    if step == 0 {
        // ADR-0175's 22N03 mapping: NumberOutOfRange is the ArgumentError
        // class, so the kind travels as data (live 2026.10.1 reports
        // Neo.ClientError.Statement.ArgumentError).
        return Err(Error::argument_value_kind(
            ErrorKind::NumberOutOfRange,
            "range() step cannot be 0",
        ));
    }
    // A range whose step runs away from the end bound is empty, decided
    // on the bounds alone before any size arithmetic, so a saturated
    // bound never faults an empty range: `range(1, -Infinity)` and
    // `range(MIN, 1, -1)` are `[]`. Only a non-empty range computes its
    // size, and a size past i64 is the arithmetic-overflow error
    // (`integer out of range`): `range(MIN, MAX)` errors while
    // `range(5, 1, -Infinity)` is `[5]` (TCK List11 [2]/[3] keep the
    // direction rule).
    if (start > end && step > 0) || (start < end && step < 0) {
        return Ok(RangePlan {
            start,
            step,
            size: 0,
        });
    }
    let size = end
        .checked_sub(start)
        .and_then(|diff| diff.checked_div(step))
        .and_then(|q| q.checked_add(1))
        .ok_or_else(|| Error::ty("integer out of range"))?;
    Ok(RangePlan { start, step, size })
}

pub(super) fn bi_range(graph: &ExecGraph<'_>, _n: &str, vals: Vec<Value>) -> Result<Value> {
    let plan = range_plan(&vals)?;
    // ADR-0463: the exact element count is known here, so one guarded
    // block charges the whole result buffer and allocates exactly it —
    // the charged model and the allocation cannot disagree. A
    // billion-element `range` is refused before a slot is reserved.
    let xs = if plan.size > 0 {
        let len = plan.len()?;
        graph.charge_exact_value_buffer(len)?;
        let mut xs = Vec::with_capacity(len);
        for value in plan.values() {
            graph.cancel_tick()?;
            xs.push(value?);
        }
        xs
    } else {
        Vec::new()
    };
    Ok(Value::List(xs.into()))
}

pub(super) fn bi_coll_flatten(graph: &ExecGraph<'_>, _n: &str, vals: Vec<Value>) -> Result<Value> {
    collection_flatten(graph, &vals)
}

pub(super) fn bi_coll_sort(_graph: &ExecGraph<'_>, n: &str, vals: Vec<Value>) -> Result<Value> {
    unary_arg(n, vals, collection_sort)
}

pub(super) fn bi_coll_indexof(_graph: &ExecGraph<'_>, _n: &str, vals: Vec<Value>) -> Result<Value> {
    collection_index_of(&vals)
}

pub(super) fn bi_coll_insert(_graph: &ExecGraph<'_>, _n: &str, vals: Vec<Value>) -> Result<Value> {
    collection_insert(vals)
}

pub(super) fn bi_coll_remove(_graph: &ExecGraph<'_>, _n: &str, vals: Vec<Value>) -> Result<Value> {
    collection_remove(vals)
}

pub(super) fn bi_coll_max(_graph: &ExecGraph<'_>, n: &str, vals: Vec<Value>) -> Result<Value> {
    unary_arg(n, vals, |value| collection_extreme(value, Extreme::Max))
}

pub(super) fn bi_coll_min(_graph: &ExecGraph<'_>, n: &str, vals: Vec<Value>) -> Result<Value> {
    unary_arg(n, vals, |value| collection_extreme(value, Extreme::Min))
}

pub(super) fn bi_coll_distinct(_graph: &ExecGraph<'_>, n: &str, vals: Vec<Value>) -> Result<Value> {
    unary_arg(n, vals, collection_distinct)
}

pub(super) fn bi_coll_zip(graph: &ExecGraph<'_>, _n: &str, vals: Vec<Value>) -> Result<Value> {
    collection_zip(graph, &vals)
}

pub(super) fn bi_coll_has_any_of(
    _graph: &ExecGraph<'_>,
    _n: &str,
    vals: Vec<Value>,
) -> Result<Value> {
    collection_has(QuantifierKind::Any, &vals)
}

pub(super) fn bi_coll_has_all_of(
    _graph: &ExecGraph<'_>,
    _n: &str,
    vals: Vec<Value>,
) -> Result<Value> {
    collection_has(QuantifierKind::All, &vals)
}

pub(super) fn bi_coll_has_none_of(
    _graph: &ExecGraph<'_>,
    _n: &str,
    vals: Vec<Value>,
) -> Result<Value> {
    collection_has(QuantifierKind::None, &vals)
}

#[cfg(test)]
mod tests;
