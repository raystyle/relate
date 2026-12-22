//! REL8-2891 item 4: `+`'s own operand rule — the concatenating
//! operator judges only its right operand, only when the left is
//! decided, against the left-domain set the reference's sentences name
//! (probed against live Enterprise 2026.10.2, 2026-12-10): numeric,
//! duration, instant, the wide `String or List<T>`, and `List<T>` alone
//! for an entity left. The
//! rescue set — a String, List or Map (the CIP map merge; live rejects
//! it) on either side — pairs unconditionally; undecided operands and
//! union lefts carry no static rule, matching the reference's own
//! decline (its runtime `Cannot add Duration and Long`).

use crate::common;

use common::fixtures::connection;
use common::rows::{assert_ce_rejection, assert_error_class, assert_rejected, rows};
use common::values::{int, list, map, string};

/// `+`'s own operand rule (REL8-2891 item 4; probed against live
/// Enterprise 2026.10.2, 2026-12-10): only the right operand is judged,
/// only when the left is decided, and the expected set follows the
/// left's domain — numeric, duration, instant, the wide
/// `String or List<T>`, or `List<T>` alone for an entity left (a Path
/// row is in the table) — with a String or List on either side
/// rescuing.
/// Value and boolean positions answer the same sentence.
#[test]
fn plus_operand_error_names_the_left_domains_set() {
    let mut conn = connection();
    rows(&mut conn, "CREATE (a:A)-[:R]->(b:B)-[:S]->(:C)");
    for (statement, want) in [
        (
            "MATCH (n) WHERE true + 1 RETURN n",
            "Type mismatch: expected String or List<T> but was Integer",
        ),
        (
            "RETURN 1 + true AS c",
            "Type mismatch: expected Float, Integer, String or List<T> but was Boolean",
        ),
        (
            "RETURN duration('P1D') + 1 AS c",
            "Type mismatch: expected String, Duration, Date, Time, LocalTime, LocalDateTime, DateTime or List<T> but was Integer",
        ),
        (
            "RETURN date('2020-01-01') + 1 AS c",
            "Type mismatch: expected String, Duration or List<T> but was Integer",
        ),
        (
            "RETURN true + true AS c",
            "Type mismatch: expected String or List<T> but was Boolean",
        ),
        (
            "RETURN point({x:1,y:2}) + 1 AS c",
            "Type mismatch: expected String or List<T> but was Integer",
        ),
        (
            "RETURN 1 + duration('P1D') AS c",
            "Type mismatch: expected Float, Integer, String or List<T> but was Duration",
        ),
        // An entity left wants List<T> alone (probed 2026-12-10).
        (
            "MATCH p1 = (a:A)-[:R]->(b:B), p2 = (b)-[:S]->(:C) RETURN p1 + p2 AS p",
            "Type mismatch: expected List<T> but was Path",
        ),
    ] {
        assert_ce_rejection(&mut conn, statement, want, "SyntaxError");
    }
}

/// `+`'s rescue and no-rule shapes keep their answers (REL8-2891 item 4):
/// a String, List or Map side pairs unconditionally, undecided operands
/// carry no rule, and a union left declines statically exactly like the
/// reference (probed 2026-12-10: live's runtime `Cannot add Duration and
/// Long`).
#[test]
fn plus_rescue_and_undecided_shapes_keep_their_answers() {
    let mut conn = connection();
    for (statement, want) in [
        ("RETURN 'a' + 1 AS c", vec![vec![string("a1")]]),
        (
            "RETURN [1] + true AS c",
            vec![vec![list(vec![int(1), relate::Value::Bool(true)])]],
        ),
        ("RETURN true + 'a' AS c", vec![vec![string("truea")]]),
        (
            "RETURN true + [1] AS c",
            vec![vec![list(vec![relate::Value::Bool(true), int(1)])]],
        ),
        // The map merge is Relate's CIP extension (live rejects it): the
        // merge answers, typed, the whole answer.
        (
            "RETURN {x: 1} + {y: 2} AS c",
            vec![vec![map(&[("x", int(1)), ("y", int(2))])]],
        ),
    ] {
        assert_eq!(rows(&mut conn, statement), want, "`{statement}`");
    }
    // Undecided operands carry no static rule; the runtime decides.
    // Against a node with x=1 both shapes hit the runtime's `+` over a
    // Boolean and an Integer — live's own runtime answer too (probed
    // 2026-12-10: `Cannot add Boolean and Long`).
    rows(&mut conn, "CREATE (:A {x: 1})");
    for statement in [
        "MATCH (n) WHERE true + n.x RETURN n", // undecided right: no static rule
        "MATCH (n) WHERE n.x + true RETURN n", // undecided left: no static rule
    ] {
        let err = assert_rejected(&mut conn, statement, "+ type mismatch");
        assert_error_class(&err, "TypeError", statement);
    }
}

/// A union left declines statically exactly like the reference (probed
/// 2026-12-10: live's runtime `Cannot add Duration and Long`, no
/// compile-time sentence).
#[test]
fn plus_union_left_declines_statically() {
    let mut conn = connection();
    // Positively: the runtime's addition failure — the TypeError class,
    // Relate's own `+ type mismatch` wording (live's is `Cannot add
    // Duration and Long`) — and not the compile-time SyntaxError
    // sentence.
    let err = assert_rejected(
        &mut conn,
        "RETURN coalesce(duration('P1D'), 1) + 1 AS c",
        "+ type mismatch",
    );
    // The compile-time sentence is the SyntaxError class; the TypeError
    // pin excludes it (no substring read needed).
    assert_error_class(&err, "TypeError", "the union-left refusal");
}
