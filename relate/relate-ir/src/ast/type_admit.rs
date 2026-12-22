//! The declared local-callable parameter type's admission policy: whether
//! a statically-known expression kind ([`type_admits_kind`], the
//! compile-time half the front's rewrite reads) or a runtime value (the
//! executor's per-row half, over the same kind table through
//! [`StaticArgKind::of_literal_value`]) satisfies a written
//! `TypeExpr` — plus the canonical text a rejection renders
//! ([`render_type_expr`]). One home beside the IR's own
//! [`TypeExpr`](super::TypeExpr), so the two layers cannot drift.
//!
//! The policy is the local-callable parameter rule, not the `IS ::`
//! type-predicate rule ([`relate_executor`]'s typematch): a declared
//! parameter type is nullable by the signature grammar (`NOT NULL` is a
//! parse error in a signature, so a `null` argument fits every declared
//! type), and the numeric scalars admit each other — an `INTEGER`
//! argument widens to a `FLOAT` parameter and a `FLOAT` argument is
//! admitted by an `INTEGER` parameter, both directions pinned by the
//! literal rule the call-site check has always applied.
//!
//! An undecided fact admits and stays the runtime's: an element-less
//! list kind (`List<T>`) against a `LIST<…>` element type, a `VECTOR`
//! kind against a coordinate/dimension-constrained `VECTOR<…>(…)`
//! (the value's own coordinates decide), and a byte array's kind (a
//! list of integers) against `ANY PROPERTY VALUE` (the value walk
//! decides). The compile-time layer rejects only what it can refute.

use std::collections::BTreeMap;

use relate_core::temporal::TemporalKind;
use relate_core::{StaticArgKind, Value};

use super::{Expr, PredefinedType, TypeExpr};

/// The statically-known kind of one lowered-argument expression — the
/// IR-model twin of the front's parser-model argument resolution, the
/// facts the statement text decides at the layer that can also see the
/// bound parameter values: a literal, a list of statically-known items
/// (uniformly one kind decorates it), a map literal, a path
/// constructor, a caller parameter's value, a call whose declared return
/// relate-core's table knows, and `count(*)`. `None` — a variable, a
/// property read, an argument-decided call, every row-decided shape —
/// stays the per-row binder's runtime check. The decided-shape set
/// matches the front resolver's for every shape both models spell; the
/// one deliberate split is the constant-expression fold (a `Binary` over
/// literals), which the front's parser-model operator lattice owns — at
/// this layer it stays the runtime's, never a second lattice.
pub fn static_arg_kind(expr: &Expr, params: &BTreeMap<String, Value>) -> Option<StaticArgKind> {
    match expr {
        Expr::Null => Some(StaticArgKind::Null),
        Expr::Bool(_) => Some(StaticArgKind::Boolean),
        Expr::Int(_) => Some(StaticArgKind::Integer),
        Expr::Float(_) => Some(StaticArgKind::Float),
        Expr::String(_) => Some(StaticArgKind::String),
        Expr::List(items) => Some(StaticArgKind::List(StaticArgKind::uniform_element(
            items.iter().map(|item| static_arg_kind(item, params)),
        ))),
        Expr::Map(_) => Some(StaticArgKind::Map),
        Expr::PathConstruct { .. } => Some(StaticArgKind::Path),
        Expr::Parameter(name) => params.get(name).and_then(StaticArgKind::of_param_value),
        Expr::Function { name, .. } => {
            name.with_str(|text| relate_core::static_call_return(&text.to_ascii_lowercase()))
        }
        Expr::CountStar => Some(StaticArgKind::Integer),
        _ => None,
    }
}

/// Whether `kind` satisfies the declared parameter type `ty` — the
/// compile-time half of the local-callable parameter admission policy.
/// Admitting is not proving: an undecided element (see the module doc)
/// admits here and stays the runtime check's.
pub fn type_admits_kind(ty: &TypeExpr, kind: &StaticArgKind) -> bool {
    // A signature type is nullable by the grammar (NOT NULL is a parse
    // error there), so a null argument fits every declared type — the
    // rule the literal call-site check has always applied, stated once
    // for every arm below.
    if matches!(kind, StaticArgKind::Null) {
        return true;
    }
    match ty {
        TypeExpr::Predefined { kind: expected, .. } => match expected {
            PredefinedType::Nothing | PredefinedType::Null => false,
            PredefinedType::Any => true,
            PredefinedType::Boolean => matches!(kind, StaticArgKind::Boolean),
            PredefinedType::String => matches!(kind, StaticArgKind::String),
            // The numeric pair admits both directions: an INTEGER
            // argument widens to FLOAT, and a FLOAT argument is
            // admitted by INTEGER.
            PredefinedType::Integer | PredefinedType::Float => {
                matches!(kind, StaticArgKind::Integer | StaticArgKind::Float)
            }
            PredefinedType::Uuid => matches!(kind, StaticArgKind::Uuid),
            PredefinedType::Date => temporal_is(kind, TemporalKind::Date),
            PredefinedType::Duration => temporal_is(kind, TemporalKind::Duration),
            PredefinedType::LocalTime => temporal_is(kind, TemporalKind::LocalTime),
            PredefinedType::ZonedTime => temporal_is(kind, TemporalKind::Time),
            PredefinedType::LocalDateTime => temporal_is(kind, TemporalKind::LocalDateTime),
            PredefinedType::ZonedDateTime => temporal_is(kind, TemporalKind::DateTime),
            PredefinedType::Node => matches!(kind, StaticArgKind::Node),
            PredefinedType::Relationship => matches!(kind, StaticArgKind::Relationship),
            PredefinedType::Path => matches!(kind, StaticArgKind::Path),
            // A map-valued parameter (`MapLikeParam`, the kind a bound
            // parameter's map value carries) is a Map at runtime, so it
            // admits a declared MAP and refuses the entity types here —
            // the runtime value's own answer, one stage earlier. The
            // reference's function-slot union rule (wherever any member
            // admits) is that rule's own, for its positions; this
            // admission answers by the value the parameter carries.
            PredefinedType::Map => {
                matches!(kind, StaticArgKind::Map | StaticArgKind::MapLikeParam)
            }
            PredefinedType::Point => matches!(kind, StaticArgKind::Point),
        },
        TypeExpr::List { element, .. } => match kind {
            StaticArgKind::List(Some(actual)) => type_admits_kind(element, actual),
            // An element-less list kind cannot refute the element type.
            StaticArgKind::List(None) => true,
            _ => false,
        },
        TypeExpr::Union(items) => items.iter().any(|item| type_admits_kind(item, kind)),
        TypeExpr::PropertyValue { .. } => match kind {
            // The value row derives from the element table plus its one
            // top-level addition: a vector stores as a whole value while
            // never being a storable element (the comment the storage
            // walk's own vocabulary pins).
            StaticArgKind::Vector => true,
            StaticArgKind::List(Some(actual)) => actual.is_storable_property_element(),
            StaticArgKind::List(None) => true,
            other => other.is_storable_property_element(),
        },
        // The kind cannot see the coordinates or the dimension: only the
        // value's own vector answers a constrained `VECTOR<…>(…)`.
        TypeExpr::Vector { .. } => matches!(kind, StaticArgKind::Vector),
    }
}

/// Whether `kind` is the temporal `expected` kind.
fn temporal_is(kind: &StaticArgKind, expected: TemporalKind) -> bool {
    matches!(kind, StaticArgKind::Temporal(actual) if *actual == expected)
}

/// The canonical text of `ty` — the same CIP-100 spelling the parser's
/// `type_normalize::render_canon` produces for the written type
/// (uppercase keywords, `LIST<…>`, `a | b` unions, `VECTOR<…>(…)`), so a
/// compile-time rejection over the parser's rendering and a runtime
/// rejection over this one read identically. [`PredefinedType::as_str`]
/// is the keyword table this renders through. The renderer answers the
/// grammar its two callers (the front's call-site rejection and the
/// executor's import check) can hand it — a signature type, which by
/// the signature grammar never carries `NOT NULL` — so it renders no
/// nullability suffix.
pub fn render_type_expr(ty: &TypeExpr) -> String {
    match ty {
        TypeExpr::Predefined { kind, .. } => kind.as_str().to_string(),
        TypeExpr::List { element, .. } => format!("LIST<{}>", render_type_expr(element)),
        TypeExpr::Union(items) => items
            .iter()
            .map(render_type_expr)
            .collect::<Vec<_>>()
            .join(" | "),
        TypeExpr::PropertyValue { .. } => "ANY PROPERTY VALUE".to_string(),
        TypeExpr::Vector {
            coord, dimension, ..
        } => {
            let mut rendered = String::from("VECTOR");
            if let Some(coord) = coord {
                rendered.push_str(&format!("<{coord} NOT NULL>"));
            }
            if let Some(dimension) = dimension {
                rendered.push_str(&format!("({dimension})"));
            }
            rendered
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn predefined(kind: PredefinedType) -> TypeExpr {
        TypeExpr::Predefined {
            kind,
            not_null: false,
        }
    }

    fn list(element: TypeExpr) -> TypeExpr {
        TypeExpr::List {
            element: Box::new(element),
            not_null: false,
        }
    }

    /// The pinned numeric pair admits both directions; every other scalar
    /// pair is exact; null fits every declared type.
    #[test]
    fn scalars_admit_by_the_parameter_rule() {
        assert!(type_admits_kind(
            &predefined(PredefinedType::Integer),
            &StaticArgKind::Integer
        ));
        assert!(type_admits_kind(
            &predefined(PredefinedType::Integer),
            &StaticArgKind::Float
        ));
        assert!(type_admits_kind(
            &predefined(PredefinedType::Float),
            &StaticArgKind::Integer
        ));
        assert!(type_admits_kind(
            &predefined(PredefinedType::Float),
            &StaticArgKind::Float
        ));
        assert!(!type_admits_kind(
            &predefined(PredefinedType::Integer),
            &StaticArgKind::String
        ));
        assert!(!type_admits_kind(
            &predefined(PredefinedType::String),
            &StaticArgKind::Integer
        ));
        // Null fits every declared parameter type; every other
        // non-numeric kind refuses INTEGER.
        assert!(
            type_admits_kind(&predefined(PredefinedType::Integer), &StaticArgKind::Null),
            "null fits every declared parameter type"
        );
        for kind in [
            StaticArgKind::Boolean,
            StaticArgKind::String,
            StaticArgKind::Map,
            StaticArgKind::Node,
            StaticArgKind::List(None),
        ] {
            assert!(
                !type_admits_kind(&predefined(PredefinedType::Integer), &kind),
                "a non-numeric kind refuses INTEGER: {kind:?}"
            );
        }
        assert!(type_admits_kind(
            &predefined(PredefinedType::Any),
            &StaticArgKind::Point
        ));
        assert!(!type_admits_kind(
            &predefined(PredefinedType::Nothing),
            &StaticArgKind::Integer
        ));
    }

    /// Temporal kinds match their own keyword only; the entities and the
    /// map are exact; a parameter's map union admits where a map admits.
    #[test]
    fn temporals_entities_and_maps_are_exact() {
        let date = StaticArgKind::Temporal(TemporalKind::Date);
        assert!(type_admits_kind(&predefined(PredefinedType::Date), &date));
        assert!(!type_admits_kind(
            &predefined(PredefinedType::ZonedDateTime),
            &date
        ));
        assert!(type_admits_kind(
            &predefined(PredefinedType::Map),
            &StaticArgKind::MapLikeParam
        ));
        assert!(!type_admits_kind(
            &predefined(PredefinedType::Node),
            &StaticArgKind::MapLikeParam
        ));
    }

    /// Lists check the element recursively; an element-less list kind
    /// admits (the runtime decides); a non-list kind never admits.
    #[test]
    fn lists_check_elements_and_defer_undecided_ones() {
        let integers = list(predefined(PredefinedType::Integer));
        assert!(type_admits_kind(
            &integers,
            &StaticArgKind::List(Some(Box::new(StaticArgKind::Integer)))
        ));
        assert!(type_admits_kind(
            &integers,
            &StaticArgKind::List(Some(Box::new(StaticArgKind::Float)))
        ));
        assert!(!type_admits_kind(
            &integers,
            &StaticArgKind::List(Some(Box::new(StaticArgKind::String)))
        ));
        assert!(type_admits_kind(&integers, &StaticArgKind::List(None)));
        assert!(!type_admits_kind(&integers, &StaticArgKind::Integer));
    }

    /// Unions admit through any member; property values admit the
    /// storable scalars and refuse the entities and the map; a vector
    /// kind admits any declared vector (the value decides coordinates).
    #[test]
    fn unions_property_values_and_vectors_admit_by_their_rules() {
        let numeric = TypeExpr::Union(vec![
            predefined(PredefinedType::Integer),
            predefined(PredefinedType::Float),
        ]);
        assert!(type_admits_kind(&numeric, &StaticArgKind::Float));
        assert!(!type_admits_kind(&numeric, &StaticArgKind::String));
        let property = TypeExpr::PropertyValue { not_null: false };
        assert!(type_admits_kind(&property, &StaticArgKind::String));
        assert!(type_admits_kind(&property, &StaticArgKind::Vector));
        assert!(!type_admits_kind(&property, &StaticArgKind::Map));
        assert!(!type_admits_kind(&property, &StaticArgKind::Node));
        assert!(type_admits_kind(
            &property,
            &StaticArgKind::List(Some(Box::new(StaticArgKind::Integer)))
        ));
        let vector = TypeExpr::Vector {
            coord: Some("FLOAT".into()),
            dimension: Some(3),
            not_null: false,
        };
        assert!(type_admits_kind(&vector, &StaticArgKind::Vector));
        assert!(!type_admits_kind(&vector, &StaticArgKind::Integer));
    }

    /// The canonical rendering mirrors the parser's: keywords, lists,
    /// unions, the vector spelling, and the NOT NULL suffix.
    #[test]
    fn rendering_mirrors_the_canonical_spelling() {
        assert_eq!(
            render_type_expr(&predefined(PredefinedType::Integer)),
            "INTEGER"
        );
        assert_eq!(
            render_type_expr(&predefined(PredefinedType::ZonedTime)),
            "ZONED TIME"
        );
        assert_eq!(
            render_type_expr(&list(predefined(PredefinedType::Float))),
            "LIST<FLOAT>"
        );
        assert_eq!(
            render_type_expr(&TypeExpr::Union(vec![
                predefined(PredefinedType::Integer),
                predefined(PredefinedType::Float),
            ])),
            "INTEGER | FLOAT"
        );
        assert_eq!(
            render_type_expr(&TypeExpr::Vector {
                coord: Some("FLOAT".into()),
                dimension: Some(3),
                not_null: false,
            }),
            "VECTOR<FLOAT NOT NULL>(3)"
        );
        // The renderer answers the signature grammar (never `NOT NULL`):
        // a hand-built not-null type still renders its base spelling.
        assert_eq!(
            render_type_expr(&TypeExpr::Predefined {
                kind: PredefinedType::String,
                not_null: true,
            }),
            "STRING"
        );
    }
}
