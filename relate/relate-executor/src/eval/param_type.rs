//! The local-callable parameter type admission (ADR-0917) — the runtime
//! half of the policy whose compile-time half is `relate-ir`'s
//! `type_admit` family: whether a value satisfies a local callable's
//! declared parameter type. Its own module beside the `IS ::`
//! type-predicate policy (`typematch`) — two deliberately different
//! rules over the same `TypeExpr`, sharing the container walks and the
//! property-value predicate their arms read.

use relate_core::StaticArgKind;
use relate_core::Value;
use relate_ir::type_admits_kind;
use relate_ir::TypeExpr;

use super::type_walks::{is_property_value, list_elements_admit, vector_matches};

/// Whether `value` satisfies a local callable's declared parameter type
/// — the runtime half of the parameter admission policy whose
/// compile-time half is [`relate_ir::type_admits_kind`] (the kind table
/// this reads through for every scalar arm, so the two layers cannot
/// drift). The parameter rule, not the `IS ::` predicate rule
/// ([`value_matches_type`]): a declared parameter type is nullable by
/// the signature grammar (`NOT NULL` is a parse error in a signature),
/// so a null value fits every declared type; and the numeric scalars
/// admit each other — an `INTEGER` value widens to a `FLOAT` parameter
/// and a `FLOAT` value is admitted by an `INTEGER` parameter, both
/// directions the literal rule at call sites has always applied.
///
/// The container arms are structural, not kind-projected: a list's
/// elements are checked per value (a mixed list is not a `LIST<T>` even
/// though its kind is `List<T>`), a byte array is checked as the integer
/// list it types as, a property value is the storable-value walk, and a
/// vector's own coordinates answer a constrained `VECTOR<…>(…)`.
pub(crate) fn value_admits_param_type(value: &Value, ty: &TypeExpr) -> bool {
    // The null rule stated once: a signature type is nullable by its
    // grammar, so a null value fits every declared type.
    if value.is_null() {
        return true;
    }
    match ty {
        TypeExpr::List { element, .. } => {
            list_elements_admit(value, element, value_admits_param_type)
        }
        TypeExpr::PropertyValue { .. } => is_property_value(value),
        TypeExpr::Vector {
            coord, dimension, ..
        } => vector_matches(value, coord.as_deref(), *dimension),
        // A union distributes through this policy's own arms — the same
        // shape the `IS ::` predicate's union arm holds — so a structural
        // member (a `LIST<…>`, a property value) is judged structurally,
        // never flattened into the scalar kind projection.
        TypeExpr::Union(items) => items
            .iter()
            .any(|item| value_admits_param_type(value, item)),
        // The scalar arms: the one kind table, over the value's own kind.
        TypeExpr::Predefined { .. } => {
            type_admits_kind(ty, &StaticArgKind::of_literal_value(value))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::typematch::value_matches_type;
    use super::*;
    use relate_core::ValueMap;
    use relate_core::VectorCoordKind;
    use relate_ir::PredefinedType;
    use relate_model::VectorCoords;
    use std::sync::Arc;

    const UUID: u128 = 0xf066_ecfc_5151_4121_8a36_b35e_00d7_2918;

    /// The parameter admission's runtime half (ADR-0917): the parameter
    /// rule, not the `IS ::` predicate rule — null fits every declared
    /// type, the numeric pair admits both directions, lists check their
    /// elements structurally (a mixed list is no `LIST<T>` even though
    /// its kind is `List<T>`), a byte array is the integer list it types
    /// as, a property value is the storable-value walk, and a vector's
    /// own coordinates answer a constrained `VECTOR<…>(…)`.
    #[test]
    fn values_admit_through_the_parameter_rule() {
        let integer = TypeExpr::Predefined {
            kind: PredefinedType::Integer,
            not_null: false,
        };
        let string = TypeExpr::Predefined {
            kind: PredefinedType::String,
            not_null: false,
        };
        let list = |xs: Vec<Value>| Value::List(xs.into());
        let integers = TypeExpr::List {
            element: Box::new(integer.clone()),
            not_null: false,
        };
        // Null fits every declared type; the numeric pair both ways.
        assert!(value_admits_param_type(&Value::Null, &integer));
        assert!(value_admits_param_type(&Value::Float(1.5), &integer));
        assert!(value_admits_param_type(
            &Value::Int(1),
            &TypeExpr::Predefined {
                kind: PredefinedType::Float,
                not_null: false,
            }
        ));
        assert!(!value_admits_param_type(
            &Value::String("x".into()),
            &integer
        ));
        // The `IS ::` predicate refuses both numeric admissions — the two
        // policies stay distinct.
        assert!(!value_matches_type(&Value::Float(1.5), &integer));
        // Lists check their elements per value.
        assert!(value_admits_param_type(
            &list(vec![Value::Int(1)]),
            &integers
        ));
        assert!(value_admits_param_type(
            &list(vec![Value::Float(1.5)]),
            &integers
        ));
        assert!(!value_admits_param_type(
            &list(vec![Value::String("a".into())]),
            &integers
        ));
        // A mixed list is not a `LIST<INTEGER>` even though its kind is
        // `List<T>`: the structural arm, not the kind projection.
        assert!(!value_admits_param_type(
            &list(vec![Value::Int(1), Value::String("a".into())]),
            &integers
        ));
        // A union's structural member is judged structurally — a mixed
        // list against a union of list types refuses where the kind
        // projection (element-less `List<T>`) would admit.
        let list_union = TypeExpr::Union(vec![
            integers.clone(),
            TypeExpr::List {
                element: Box::new(string.clone()),
                not_null: false,
            },
        ]);
        assert!(!value_admits_param_type(
            &list(vec![Value::Int(1), Value::String("a".into())]),
            &list_union
        ));
        // A byte array is the integer list it types as.
        assert!(value_admits_param_type(
            &Value::Bytes(vec![1u8, 2].into()),
            &integers
        ));
        // A property value is the storable-value walk.
        let property = TypeExpr::PropertyValue { not_null: false };
        assert!(value_admits_param_type(&Value::Uuid(UUID), &property));
        assert!(!value_admits_param_type(
            &Value::Map(Arc::new(ValueMap::new())),
            &property
        ));
        assert!(!value_admits_param_type(
            &list(vec![Value::Null]),
            &property
        ));
        // A vector's coordinates and dimension answer the constraint.
        let vector = TypeExpr::Vector {
            coord: Some("FLOAT".into()),
            dimension: Some(2),
            not_null: false,
        };
        let coords = |n: usize| Value::Vector {
            coord: VectorCoordKind::Float64,
            coords: VectorCoords::F64(vec![0.0; n].into()),
        };
        assert!(value_admits_param_type(&coords(2), &vector));
        assert!(!value_admits_param_type(&coords(3), &vector));
        // A union admits through any member.
        let numeric = TypeExpr::Union(vec![
            integer,
            TypeExpr::Predefined {
                kind: PredefinedType::Float,
                not_null: false,
            },
        ]);
        assert!(value_admits_param_type(&Value::Float(1.5), &numeric));
        assert!(!value_admits_param_type(&Value::Bool(true), &numeric));
        assert!(!value_admits_param_type(&Value::Bool(true), &string));
    }
}
