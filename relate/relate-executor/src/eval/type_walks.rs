//! The value-level type walks the two `TypeExpr` policies share — the
//! `IS ::` type predicate's (`typematch`) and the local-callable
//! parameter admission's (`param_type`, ADR-0917): the list/byte-array
//! element walk a policy's own recursive admission feeds, the vector
//! value match over a declared coordinate name and dimension, and the
//! storable-property-value predicate. Their own module — the lowest
//! shared one — so each policy keeps only its own arms and neither
//! reaches into a sibling's file.

use relate_core::Value;
use relate_ir::TypeExpr;

/// Whether `value` is a vector satisfying the declared coordinate name
/// and dimension (each `None` unconstrained) — the one vector value
/// match both type policies read: the `IS ::` predicate's and the
/// local-callable parameter admission's.
pub(crate) fn vector_matches(value: &Value, coord: Option<&str>, dimension: Option<i64>) -> bool {
    matches!(
        value,
        Value::Vector { coord: actual, coords }
            if coord.is_none_or(|c| c == actual.canonical_name())
                // The checked narrowing: a declared dimension past the
                // target's usize admits nothing (a plain `as` would
                // truncate it on 32-bit targets — wasm32 included).
                && dimension.is_none_or(|d| usize::try_from(d).is_ok_and(|d| d == coords.len()))
    )
}

/// The container walk both type policies share — the `IS ::` predicate's
/// ([`value_matches_type`]) and the local-callable parameter admission's
/// ([`super::param_type::value_admits_param_type`]): a list's elements,
/// each checked through the policy's own recursive admission, and a byte
/// array checked as the integer list it types as (ADR-0327). One walk,
/// so the two policies differ only in their null rule and their scalar
/// arms.
pub(crate) fn list_elements_admit(
    value: &Value,
    element: &TypeExpr,
    admit: fn(&Value, &TypeExpr) -> bool,
) -> bool {
    match value {
        Value::List(items) => items.iter().all(|item| admit(item, element)),
        Value::Bytes(bytes) => bytes
            .iter()
            .all(|&item| admit(&Value::Int(item.into()), element)),
        _ => false,
    }
}

/// Whether `value` is storable as a property value — the exact predicate
/// `SET n.p = value` admits, derived from the one property-value walk
/// ([`crate::props::property_value_invalidity`]) instead of a second
/// taxonomy: a value is a property value when it is non-null and the walk
/// finds no invalidity. An empty list is therefore a property value (the
/// walk has no item to reject), matching `SET n.p = []` and
/// `[] IS :: ANY PROPERTY VALUE` on the reference engine.
pub(crate) fn is_property_value(value: &Value) -> bool {
    !value.is_null() && crate::props::property_value_invalidity(value).is_none()
}
