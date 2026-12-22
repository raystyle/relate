//! REL8-2598's union-nullability pins, split out of
//! `type_predicates.rs` (which keeps the general predicate shapes and
//! the VECTOR suite): the closed union's all-or-none `NOT NULL` rule
//! exempts the bottom type, and an `ANY<...>` bracket's members splice
//! into the outer component list. The grammar lives in
//! `parser/types.rs`; the engine-level family is the
//! `rel8_2598_union_nothing_nullability` integration module.
use super::*;

/// REL8-2598: `NOTHING`, the bottom type, casts no vote in the closed
/// union's all-or-none `NOT NULL` rule (the reference engine accepts
/// `INTEGER NOT NULL | NOTHING`): it holds no values at all -- not even
/// null -- so its nullability is vacuous. Every spelling that
/// simplifies to the bottom type is exempt alike (`NOTHING NOT NULL`,
/// `NULL NOT NULL`), and every mixed spelling without a bottom-type
/// member stays the compile-time error -- `NULL` is nullable, but it is
/// not bottom.
#[test]
fn test_parse_union_nullability_exempts_nothing() {
    assert_eq!(
        is_type_of("RETURN 1 IS :: INTEGER NOT NULL | NOTHING AS r").type_expr,
        TypeExpr::Union(vec![
            TypeExpr::Predefined {
                kind: PredefinedKind::Integer,
                not_null: true,
            },
            TypeExpr::Predefined {
                kind: PredefinedKind::Nothing,
                not_null: false,
            },
        ])
    );
    for query in [
        // Order does not matter, `!` follows the same rule, and NOTHING
        // among several NOT NULL members is equally uniform.
        "RETURN 1 IS :: NOTHING | INTEGER NOT NULL AS r",
        "RETURN 1 IS :: INTEGER! | NOTHING AS r",
        "RETURN 1 IS :: INTEGER NOT NULL | NOTHING | STRING NOT NULL AS r",
        // Every spelling that simplifies to the bottom type is exempt
        // alike (CIP-100): NOTHING NOT NULL and NULL NOT NULL are
        // NOTHING once simplified, on either side of the divide.
        "RETURN 1 IS :: INTEGER | NOTHING NOT NULL AS r",
        "RETURN 1 IS :: INTEGER NOT NULL | NOTHING NOT NULL AS r",
        "RETURN 1 IS :: INTEGER | NULL NOT NULL AS r",
        "RETURN 1 IS :: INTEGER NOT NULL | NULL NOT NULL AS r",
        // The bracket spellings splice flat (see the sibling test), so
        // they follow the same rule.
        "RETURN 1 IS :: ANY<INTEGER NOT NULL | NOTHING> AS r",
        "RETURN 1 IS :: ANY<NOTHING> | INTEGER NOT NULL AS r",
        "RETURN 1 IS :: ANY<NULL NOT NULL> | INTEGER NOT NULL AS r",
        "RETURN 1 IS :: INTEGER NOT NULL | ANY<STRING NOT NULL> AS r",
        "RETURN 1 IS :: INTEGER NOT NULL | ANY<STRING NOT NULL | NOTHING> AS r",
    ] {
        assert!(parse(query).is_ok(), "{query}");
    }
    for query in [
        "RETURN 1 IS :: INTEGER NOT NULL | STRING AS r",
        "RETURN 1 IS :: INTEGER NOT NULL | NULL AS r",
        "RETURN 1 IS :: NOTHING | INTEGER NOT NULL | STRING AS r",
        // The spliced members vote like bare ones, so a NOT NULL
        // bracket beside a plain member is the mixed spelling it always
        // spelled -- and the plain NULL type is nullable, not bottom.
        "RETURN 1 IS :: ANY<STRING NOT NULL> | INTEGER AS r",
        "RETURN 1 IS :: ANY<STRING> | INTEGER NOT NULL AS r",
    ] {
        assert!(parse(query).is_err(), "{query}");
    }
}

/// An `ANY<...>` bracket's members splice into the outer component
/// list flat (the flattening CIP-100's normalizer applies, done at
/// parse), and a bracket carrying one member unwraps to that member
/// (the CIP-100 one-member simplification).
#[test]
fn test_parse_bracketed_union_splices_flat() {
    assert_eq!(
        is_type_of("RETURN 1 IS :: ANY<STRING NOT NULL> | INTEGER NOT NULL AS r").type_expr,
        TypeExpr::Union(vec![
            TypeExpr::Predefined {
                kind: PredefinedKind::String,
                not_null: true,
            },
            TypeExpr::Predefined {
                kind: PredefinedKind::Integer,
                not_null: true,
            },
        ])
    );
    assert_eq!(
        is_type_of("RETURN 1 IS :: ANY<STRING NOT NULL> AS r").type_expr,
        TypeExpr::Predefined {
            kind: PredefinedKind::String,
            not_null: true,
        }
    );
}
