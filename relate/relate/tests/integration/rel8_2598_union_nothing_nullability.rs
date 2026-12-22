//! REL8-2598: the closed-union all-or-none `NOT NULL` rule (CIP-86 "Not
//! Null Uses") rejected `INTEGER NOT NULL | NOTHING` where the reference
//! engine accepts it. `NOTHING` is the bottom type: it holds no values at
//! all -- not even null -- so its nullability is vacuous and `A NOT NULL |
//! NOTHING` is exactly the non-null `A NOT NULL` (CIP-100 drops the
//! redundant `NOTHING` member as a subtype of everything, and it never
//! triggers the all-nullable collapse). The parse-time rule now exempts
//! every spelling that simplifies to the bottom type -- `NOTHING NOT
//! NULL` and `NULL NOT NULL` are `NOTHING` once simplified -- and an
//! `ANY<...>` bracket component's members splice into the outer list
//! flat (the CIP-100 flattening, done at parse) so the rule votes over
//! members directly. The mixed spellings the engines already agreed on
//! (a plain nullable member, the `NULL` type, and the all-`NOT NULL`
//! union) are pinned beside the repros, unchanged.

use crate::common;

use relate::{Connection, Value};

use common::fixtures::connection;
use common::rows::{err_text, scalar_one};

/// The one rejection pin every mixed-nullability test asserts through:
/// the query fails with the closed-union mixed-nullability parse error.
fn rejects_mixed_nullability(c: &mut Connection, query: &str) {
    let error = err_text(c.query(query));
    assert!(
        error.contains("mixed nullability among union components"),
        "{query}\n  expected the mixed-nullability rejection, got: {error}"
    );
}

/// The repro and its spellings: `NOTHING` beside one or more `NOT NULL`
/// members parses, and the union answers as its non-NOTHING members do.
#[test]
fn nothing_beside_not_null_union_members_answers_like_them() {
    let mut c = connection();
    for query in [
        "RETURN 1 IS :: INTEGER NOT NULL | NOTHING AS c",
        "RETURN 1 IS :: NOTHING | INTEGER NOT NULL AS c",
        "RETURN 1 IS :: INTEGER! | NOTHING AS c",
        "RETURN 1 IS :: ANY<INTEGER NOT NULL | NOTHING> AS c",
        "RETURN 1 IS :: INTEGER NOT NULL | NOTHING | STRING NOT NULL AS c",
        // Every spelling that simplifies to the bottom type is exempt
        // alike (CIP-100): NOTHING NOT NULL and NULL NOT NULL are
        // NOTHING once simplified, on either side of the divide.
        "RETURN 1 IS :: INTEGER | NOTHING NOT NULL AS c",
        "RETURN 1 IS :: INTEGER NOT NULL | NOTHING NOT NULL AS c",
        "RETURN 1 IS :: INTEGER | NULL NOT NULL AS c",
        "RETURN 1 IS :: INTEGER NOT NULL | NULL NOT NULL AS c",
        "RETURN 1 IS :: ANY<NULL NOT NULL> | INTEGER NOT NULL AS c",
    ] {
        assert_eq!(scalar_one(&mut c, query), Value::Bool(true), "{query}");
    }
    // The union is still the non-null INTEGER: null matches neither the
    // NOT NULL member nor the bottom type, and the negated form
    // follows.
    assert_eq!(
        scalar_one(&mut c, "RETURN null IS :: INTEGER NOT NULL | NOTHING AS c"),
        Value::Bool(false)
    );
    assert_eq!(
        scalar_one(&mut c, "RETURN 1 IS NOT :: INTEGER NOT NULL | NOTHING AS c"),
        Value::Bool(false)
    );
}

/// `NOTHING` beside plain (nullable) members was already uniform before
/// the exemption and stays so.
#[test]
fn nothing_beside_nullable_union_members_stays_uniform() {
    let mut c = connection();
    assert_eq!(
        scalar_one(&mut c, "RETURN 1 IS :: INTEGER | NOTHING AS c"),
        Value::Bool(true)
    );
    // The nullable member still admits null; the bottom type never
    // does, alone or as a member -- in every bottom spelling.
    assert_eq!(
        scalar_one(&mut c, "RETURN null IS :: INTEGER | NOTHING AS c"),
        Value::Bool(true)
    );
    assert_eq!(
        scalar_one(&mut c, "RETURN null IS :: INTEGER | NULL NOT NULL AS c"),
        Value::Bool(true)
    );
    assert_eq!(
        scalar_one(&mut c, "RETURN null IS :: NOTHING AS c"),
        Value::Bool(false)
    );
}

/// An `ANY<...>` bracket component's members splice into the outer
/// list flat (the CIP-100 flattening, done at parse), so the bracket
/// spelling and the bare spelling of one type parse the same: a NOT
/// NULL bracket beside NOT NULL members is uniform, the bottom type
/// spelled through brackets casts no vote, and a NOT NULL bracket
/// beside a plain member is the mixed spelling it always spelled.
#[test]
fn a_bracketed_union_component_splices_into_the_outer_list() {
    let mut c = connection();
    for query in [
        "RETURN 1 IS :: INTEGER NOT NULL | ANY<STRING NOT NULL> AS c",
        "RETURN 1 IS :: ANY<NOTHING> | INTEGER NOT NULL AS c",
        "RETURN 1 IS :: INTEGER NOT NULL | ANY<STRING NOT NULL | NOTHING> AS c",
    ] {
        assert_eq!(scalar_one(&mut c, query), Value::Bool(true), "{query}");
    }
    for query in [
        "RETURN 1 IS :: ANY<STRING NOT NULL> | INTEGER AS c",
        // The nullable-union-beside-NOT-NULL spelling was already the
        // mixed rejection before the member-level vote; it stays it.
        "RETURN 1 IS :: ANY<STRING> | INTEGER NOT NULL AS c",
    ] {
        rejects_mixed_nullability(&mut c, query);
    }
}

/// The mixed-nullability spellings the engines already agree on stay
/// rejected exactly as before: a plain nullable member, and the `NULL`
/// type -- nullable, but not bottom.
#[test]
fn mixed_nullability_without_nothing_stays_rejected() {
    let mut c = connection();
    for query in [
        "RETURN 1 IS :: INTEGER NOT NULL | STRING AS c",
        "RETURN 1 IS :: INTEGER NOT NULL | NULL AS c",
        "RETURN 1 IS :: NOTHING | INTEGER NOT NULL | STRING AS c",
    ] {
        rejects_mixed_nullability(&mut c, query);
    }
    // The all-NOT-NULL union keeps answering true.
    assert_eq!(
        scalar_one(
            &mut c,
            "RETURN 1 IS :: INTEGER NOT NULL | STRING NOT NULL AS c"
        ),
        Value::Bool(true)
    );
}
