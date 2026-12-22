//! The procedure argument type-string vocabulary: the one matchers and
//! normalization the registry's declared type strings (`STRING`,
//! `INTEGER`, `LIST<FLOAT>`, `BOOLEAN|MAP`, …) read — the value-level
//! matcher the executor's per-row binder calls, the kind-level
//! projection the facade's compile-time `CALL` validation calls over
//! statically-known argument kinds, the one normalization both halves
//! share, and the one rejection sentence both stages compose. Split from
//! the registry hub (the `mod signatures` precedent) so the type
//! vocabulary stays one concern per file beside the type strings it
//! interprets.

use relate_core::{StaticArgKind, Value};

/// Whether a statically-known argument kind satisfies a procedure
/// argument type string — the kind-level projection of the per-row
/// binder's [`matches_normalized_type`]: for every kind a statement-text
/// argument can spell, the two answer alike (a null kind like a null
/// value matches everything, an `INTEGER` kind matches a `FLOAT` type as
/// an integer value does, a `FLOAT` kind refuses an `INTEGER` type as a
/// float value does). The compile-time `CALL` validation's computed
/// expression check reads this over the statically-typed arguments the
/// statement text decides; everything a row decides stays the per-row
/// binder's.
pub fn kind_matches_proc_type(kind: &StaticArgKind, ty: &str) -> bool {
    let normalized = normalize_proc_type(ty);
    if matches!(kind, StaticArgKind::Null) || normalized.is_empty() || normalized == "ANY" {
        return true;
    }
    if normalized.contains('|') {
        return normalized
            .split('|')
            .any(|alternative| kind_matches_proc_type(kind, alternative.trim()));
    }
    if normalized == "LIST" || normalized.starts_with("LIST<") {
        return matches!(kind, StaticArgKind::List(_));
    }
    match normalized.as_str() {
        "STRING" => matches!(kind, StaticArgKind::String),
        "INTEGER" | "INT" => matches!(kind, StaticArgKind::Integer),
        "FLOAT" => matches!(kind, StaticArgKind::Integer | StaticArgKind::Float),
        "NUMBER" => matches!(kind, StaticArgKind::Integer | StaticArgKind::Float),
        "BOOLEAN" | "BOOL" => matches!(kind, StaticArgKind::Boolean),
        // A map-valued parameter kind (`MapLikeParam`) is a Map at
        // runtime: it admits a declared MAP and refuses the entity types
        // — the runtime value's own answer, one stage earlier (the
        // reference's function-slot union rule is that rule's own, for
        // its positions).
        "MAP" => matches!(kind, StaticArgKind::Map | StaticArgKind::MapLikeParam),
        "NODE" => matches!(kind, StaticArgKind::Node),
        "RELATIONSHIP" | "REL" => matches!(kind, StaticArgKind::Relationship),
        "PATH" => matches!(kind, StaticArgKind::Path),
        "BYTES" => false,
        "DATE" | "DATETIME" | "LOCAL DATETIME" | "LOCALDATETIME" | "TIME" | "LOCAL TIME"
        | "LOCALTIME" | "DURATION" => matches!(kind, StaticArgKind::Temporal(_)),
        "POINT" => matches!(kind, StaticArgKind::Point),
        "UUID" => matches!(kind, StaticArgKind::Uuid),
        "VECTOR" => matches!(kind, StaticArgKind::Vector),
        _ => false,
    }
}

/// One signature's declared type string in the vocabulary's own form —
/// trimmed, `?`-stripped, uppercased. The binder normalizes its binding's
/// declared types once at construction, so the per-row check never pays
/// this again.
pub(crate) fn normalize_proc_type(ty: &str) -> String {
    ty.trim().trim_end_matches('?').trim().to_ascii_uppercase()
}

/// The one rejection sentence of the `CALL` argument-type family — the
/// detail both stages compose under their own error constructors (the
/// facade's compile-time `Error::syntax`, the per-row binder's typed
/// `Error::invalid_argument_type`): the procedure, the argument's
/// declared name when the stage knows it (the binder resolves by name;
/// the compile-time check judges positional expressions and keeps the
/// positional sentence), and the declared type string in the
/// vocabulary's own normalized form. One home beside the matchers that
/// decide the refusal, so the two stages' texts cannot drift apart.
pub fn proc_argument_type_detail(
    procedure: &str,
    arg_name: Option<&str>,
    declared: &str,
) -> String {
    match arg_name {
        Some(name) => format!(
            "{procedure} argument `{name}` expects {}",
            normalize_proc_type(declared)
        ),
        None => format!(
            "{procedure} argument expects {}",
            normalize_proc_type(declared)
        ),
    }
}

/// The vocabulary match over an already-normalized type string (a
/// signature may declare several admissible types — `BOOLEAN|MAP`, the
/// Cypher 25 and legacy forms of one argument — each alternative already
/// normalized with the whole).
pub(crate) fn matches_normalized_type(v: &Value, ty: &str) -> bool {
    if v.is_null() || ty.is_empty() || ty == "ANY" {
        return true;
    }
    if ty.contains('|') {
        // Each alternative trims on its own: a union spelled with spaces
        // (`STRING | INTEGER`) normalizes as a whole, so the split arms
        // can carry leading or trailing blanks.
        return ty
            .split('|')
            .any(|alternative| matches_normalized_type(v, alternative.trim()));
    }
    // The accepted type vocabulary is explicit and fails closed: an unknown
    // (typo'd or unmodelled) name does not silently disable checking.
    // Generic lists (`LIST<FLOAT>`, `LIST<NODE>`, …) share the list check.
    if ty == "LIST" || ty.starts_with("LIST<") {
        return matches!(v, Value::List(_));
    }
    match ty {
        "STRING" => matches!(v, Value::String(_)),
        "INTEGER" | "INT" => matches!(v, Value::Int(_)),
        "FLOAT" => matches!(v, Value::Float(_) | Value::Int(_)),
        "NUMBER" => matches!(v, Value::Int(_) | Value::Float(_)),
        "BOOLEAN" | "BOOL" => matches!(v, Value::Bool(_)),
        "MAP" => matches!(v, Value::Map(_)),
        "NODE" => matches!(v, Value::Node(_)),
        "RELATIONSHIP" | "REL" => matches!(v, Value::Relationship(_)),
        "PATH" => matches!(v, Value::Path(_)),
        "BYTES" => matches!(v, Value::Bytes(_)),
        "DATE" | "DATETIME" | "LOCAL DATETIME" | "LOCALDATETIME" | "TIME" | "LOCAL TIME"
        | "LOCALTIME" | "DURATION" => matches!(v, Value::Temporal(_)),
        "POINT" => matches!(v, Value::Point(_)),
        "UUID" => matches!(v, Value::Uuid(_)),
        "VECTOR" => matches!(v, Value::Vector { .. }),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use relate_core::{Node, PointValue, PropertyMap, Relationship, VectorCoordKind};
    use relate_core::{Path, ValueMap};
    use relate_model::VectorCoords;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    /// The witness UUID, as the sibling type-walk tests spell it (a named
    /// constant, never an inline literal).
    const UUID: u128 = 0xf066_ecfc_5151_4121_8a36_b35e_00d7_2918;

    /// ADR-0463 round 6: the list spelling is exactly `LIST` or `LIST<…>`;
    /// a bare prefix match would silently accept `LISTS`/`LISTING` as any
    /// list, re-opening the fail-closed vocabulary.
    #[test]
    fn list_type_accepts_only_list_or_list_generic() {
        let list = Value::List(Vec::new().into());
        assert!(matches_normalized_type(&list, &normalize_proc_type("LIST")));
        assert!(matches_normalized_type(
            &list,
            &normalize_proc_type("LIST<FLOAT>")
        ));
        assert!(matches_normalized_type(
            &list,
            &normalize_proc_type("list<string>")
        ));
        assert!(!matches_normalized_type(
            &list,
            &normalize_proc_type("LISTS")
        ));
        assert!(!matches_normalized_type(
            &list,
            &normalize_proc_type("LISTING")
        ));
        assert!(!matches_normalized_type(
            &Value::Int(1),
            &normalize_proc_type("LISTS")
        ));
    }

    /// The kind-level projection answers exactly the value matcher for
    /// every kind a statement-text argument can spell and every type
    /// string the registry vocabulary declares (ADR-0917): a null kind
    /// like a null value, an `INTEGER` kind into `FLOAT` as an integer
    /// value, a `FLOAT` kind refused by `INTEGER` as a float value, the
    /// temporals into every temporal name, and the unknown name failing
    /// closed on both. Every kind with a dedicated arm is pinned — the
    /// entities and the map-parameter union included.
    #[test]
    fn kind_projection_agrees_with_the_value_matcher() {
        let temporal = Value::temporal(relate_core::Temporal::Duration {
            months: 1,
            days: 0,
            nanos: 0,
        });
        let props = || PropertyMap::share(BTreeMap::new());
        let node = Value::from_node(Node::new(-1, Arc::new(vec![]), props()));
        let cases: [(StaticArgKind, Value); 15] = [
            (StaticArgKind::Null, Value::Null),
            (StaticArgKind::Boolean, Value::Bool(true)),
            (StaticArgKind::Integer, Value::Int(1)),
            (StaticArgKind::Float, Value::Float(1.5)),
            (StaticArgKind::String, Value::String("x".into())),
            (StaticArgKind::Map, Value::Map(Arc::new(ValueMap::new()))),
            (
                StaticArgKind::MapLikeParam,
                Value::Map(Arc::new(ValueMap::new())),
            ),
            (
                StaticArgKind::List(Some(Box::new(StaticArgKind::Integer))),
                Value::List(vec![Value::Int(1)].into()),
            ),
            (StaticArgKind::Node, node),
            (
                StaticArgKind::Relationship,
                Value::from_relationship(Relationship::new(-2, -1, -1, "T".to_string(), props())),
            ),
            (
                StaticArgKind::Path,
                Value::Path(Arc::new(Path {
                    nodes: vec![],
                    rels: vec![],
                })),
            ),
            (
                StaticArgKind::Point,
                Value::Point(Box::new(PointValue::cartesian_2d(1.0, 2.0))),
            ),
            (
                StaticArgKind::Temporal(relate_core::temporal::TemporalKind::Duration),
                temporal,
            ),
            (StaticArgKind::Uuid, Value::Uuid(UUID)),
            (
                StaticArgKind::Vector,
                Value::vector(
                    VectorCoordKind::Float64,
                    VectorCoords::F64(vec![1.0].into()),
                ),
            ),
        ];
        let vocabulary = [
            "ANY",
            "",
            "STRING",
            "INTEGER",
            "INT",
            "FLOAT",
            "NUMBER",
            "BOOLEAN",
            "BOOL",
            "MAP",
            "NODE",
            "RELATIONSHIP",
            "REL",
            "PATH",
            "BYTES",
            "DATE",
            "DATETIME",
            "DURATION",
            "LOCALDATETIME",
            "LOCAL DATETIME",
            "TIME",
            "LOCALTIME",
            "LOCAL TIME",
            "POINT",
            "UUID",
            "VECTOR",
            "LIST",
            "LIST<FLOAT>",
            "STRING|INTEGER",
            "STRING | INTEGER",
            "STRING?",
            "no-such-type",
        ];
        for (kind, value) in cases {
            for ty in vocabulary {
                assert_eq!(
                    kind_matches_proc_type(&kind, ty),
                    matches_normalized_type(&value, &normalize_proc_type(ty)),
                    // The case is named by its kind and type string — the
                    // witness value itself stays out of the message (a
                    // formatted UUID in an assert text is what the
                    // code-scanning sensitive-data rule keys on).
                    "kind {kind:?} over `{ty}`"
                );
            }
        }
    }
}
