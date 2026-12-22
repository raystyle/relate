//! REL8-2624: an updating query without `RETURN` whose pipeline carries an
//! in-query procedure call (`CALL proc() YIELD …` ahead of the update) has
//! no result — differential testing against the reference engine showed
//! Relate returning the pipeline's surviving rows (the call's `YIELD`
//! columns, and even the update's own bound variables) where the reference
//! returns none. The concluding-CALL finisher (`concluding_call_columns`)
//! projected the rows' visible keys whenever a part *contained* a
//! procedure call; the rule is the documented one — a part that
//! *concludes* with a call. The controls that already agreed (an
//! `UNWIND`-fed update, a `CALL { … }`-fed update) and the
//! `RETURN`-after-update variant are pinned beside the repros.

use crate::common;

use common::fixtures::connection;
use common::rows::{count, rows, scalar_one};
use relate::Value;

/// The finding's two repros: the update concludes the query, so the
/// statement has no result — and the update still lands.
#[test]
fn an_update_after_an_in_query_call_yield_returns_no_rows() {
    let mut c = connection();
    assert!(
        rows(&mut c, "CALL db.ping() YIELD success CREATE (:Z)").is_empty(),
        "the ping column must not leak through the CREATE"
    );
    assert_eq!(count(&mut c, "MATCH (z:Z) RETURN count(*)"), 1);

    let mut c = connection();
    rows(&mut c, "CREATE (thriller:Genre)");
    assert!(
        rows(
            &mut c,
            "CALL db.labels() YIELD label CREATE (m:Z {l: label})"
        )
        .is_empty(),
        "neither the label column nor the created node may leak through the CREATE"
    );
    assert_eq!(
        scalar_one(&mut c, "MATCH (m:Z) RETURN m.l"),
        Value::String("Genre".into())
    );
}

/// The update tail's shape does not matter: `MERGE`, `SET`, `DELETE` and
/// `FOREACH` conclusions after an in-query `CALL … YIELD` are equally
/// result-less, and so is the same update with a `WITH` between the call
/// and the write.
#[test]
fn every_update_tail_after_a_call_yield_returns_no_rows() {
    let mut c = connection();
    rows(&mut c, "CREATE (d:Z {x: 0})");
    for statement in [
        "CALL db.ping() YIELD success MERGE (:Z)",
        "CALL db.ping() YIELD success MATCH (d:Z) SET d.x = 1",
        "CALL db.ping() YIELD success MATCH (d:Z) DELETE d",
        "CALL db.ping() YIELD success FOREACH (x IN [1, 2] | CREATE (:Z))",
        "CALL db.ping() YIELD success WITH success CREATE (:Z)",
    ] {
        assert!(rows(&mut c, statement).is_empty(), "{statement}");
    }
}

/// The controls the engines already agreed on: an `UNWIND`-fed update and
/// a `CALL { … }`-fed update conclude in the update, so no rows.
#[test]
fn the_agreed_controls_keep_returning_no_rows() {
    let mut c = connection();
    rows(&mut c, "CREATE (:City), (:Genre {name: 'x'})");
    assert!(rows(&mut c, "UNWIND [1, 2] AS x CREATE (:Z)").is_empty());
    assert!(rows(
        &mut c,
        "MATCH (n:City) CALL () { MATCH (m:Genre) RETURN m.name AS g } CREATE (:Z)"
    )
    .is_empty());
}

/// A `RETURN` after the update keeps its result: the rule judges the
/// query's conclusion, never its interior.
#[test]
fn a_return_after_the_update_still_returns_rows() {
    let mut c = connection();
    assert_eq!(
        scalar_one(
            &mut c,
            "CALL db.ping() YIELD success CREATE (:Z) RETURN success"
        ),
        Value::Bool(true)
    );
}

/// A call that does conclude the query keeps its rows (the standalone
/// call, the one yielding conclusion the planner admits).
#[test]
fn a_concluding_call_still_returns_its_rows() {
    let mut c = connection();
    assert_eq!(
        scalar_one(&mut c, "CALL db.ping() YIELD success"),
        Value::Bool(true)
    );
}
