//! `USING INDEX` vs `USING SCAN` agreement and hint validation for the
//! Cypher 25 chronological comparisons (`IS [NOT] BEFORE | AFTER | SAME
//! INSTANT | SAME REPRESENTATION`) — default dialect since the graduation
//! from the `chronological-comparisons` preview row (ADR-0922).

use crate::common;
use common::rows::scalar_one;
use relate::{Connection, Value};

fn indexed_events(seed: &str, prop: &str) -> Connection {
    let mut c = common::fixtures::connection();
    common::rows::run(&mut c, seed);
    common::rows::run(
        &mut c,
        &format!("CREATE RANGE INDEX Event_{prop} FOR (n:Event) ON (n.{prop})"),
    );
    common::rows::run(&mut c, "CALL db.awaitIndexes()");
    c
}

fn assert_hints_agree<S: AsRef<str>>(c: &mut Connection, hints: &[&str], cases: &[(S, i64)]) {
    for (predicate, want) in cases {
        let predicate = predicate.as_ref();
        for &hint in hints {
            let q = format!("MATCH (n:Event) {hint} WHERE {predicate} RETURN count(n) AS matches");
            assert_eq!(scalar_one(c, &q), Value::Int(*want), "{q}");
        }
    }
}

#[test]
fn datetime_and_mixed_bounds_agree_across_scan_and_index_hints() {
    let mut c = indexed_events(
        "CREATE (:Event {at: datetime('2020-01-01T10:00Z')}),
                (:Event {at: datetime('2020-01-01T12:00+01:00')}),
                (:Event {at: datetime('2020-01-01T11:00Z')}),
                (:Event {at: datetime('2020-01-02T00:00Z')}),
                (:Event {at: 'not a temporal'})",
        "at",
    );
    assert_hints_agree(
        &mut c,
        &[
            "USING SCAN n:Event",
            "USING INDEX n:Event(at)",
            "USING RANGE INDEX n:Event(at)",
        ],
        &[
            ("n.at IS SAME INSTANT datetime('2020-01-01T11:00Z')", 2),
            ("n.at IS BEFORE datetime('2020-01-01T11:00Z')", 1),
            ("n.at IS AFTER datetime('2020-01-01T11:00Z')", 1),
            ("n.at IS NOT BEFORE datetime('2020-01-01T11:00Z')", 3),
            ("n.at IS NOT AFTER datetime('2020-01-01T11:00Z')", 3),
            (
                "n.at IS SAME REPRESENTATION datetime('2020-01-01T11:00Z')",
                1,
            ),
            ("n.at IS NOT SAME INSTANT datetime('2020-01-01T11:00Z')", 3),
            (
                "n.at IS NOT SAME REPRESENTATION datetime('2020-01-01T11:00Z')",
                4,
            ),
            ("n.at IS BEFORE 'not a temporal'", 0),
            ("n.at IS BEFORE date('2020-01-01')", 0),
            ("n.at IS NOT BEFORE date('2020-01-01')", 0),
        ],
    );
}

#[test]
fn text_and_point_index_hints_reject_chronological_comparisons() {
    let mut c = indexed_events("CREATE (:Event {at: datetime('2020-01-01T10:00Z')})", "at");
    for bad_hint in [
        "USING TEXT INDEX n:Event(at)",
        "USING POINT INDEX n:Event(at)",
    ] {
        let q = format!(
            "MATCH (n:Event) {bad_hint} WHERE n.at IS BEFORE datetime('2020-01-01T11:00Z') RETURN count(n)"
        );
        common::rows::assert_ce_rejection(
            &mut c,
            &q,
            &format!("the hint(s) {bad_hint} cannot be fulfilled"),
            "SyntaxError",
        );
    }
}

#[test]
fn max_offset_agrees_across_scan_and_index_hints() {
    let mut c = indexed_events(
        "CREATE (:Event {at: datetime('2020-01-01T12:00Z')}),
                (:Event {at: datetime('2020-01-02T06:00+18:00')})",
        "at",
    );
    assert_hints_agree(
        &mut c,
        &["USING SCAN n:Event", "USING INDEX n:Event(at)"],
        &[
            ("n.at IS SAME INSTANT datetime('2020-01-01T12:00Z')", 2),
            ("n.at IS AFTER datetime('2020-01-01T12:00Z')", 0),
            ("n.at IS NOT AFTER datetime('2020-01-01T12:00Z')", 2),
        ],
    );
}

#[test]
fn type_maximums_agree_across_scan_and_index_hints() {
    for (terminal, earlier) in [
        ("localtime('23:59:59.999999999')", "localtime('12:00')"),
        ("date('+999999999-12-31')", "date('+999999999-12-30')"),
        (
            "localdatetime('+999999999-12-31T23:59:59.999999999')",
            "localdatetime('2020-01-01T12:00')",
        ),
        ("time('23:59:59.999999999-18:00')", "time('12:00Z')"),
        (
            "datetime('+999999999-12-31T23:59:59.999999999-18:00')",
            "datetime('2020-01-01T12:00Z')",
        ),
    ] {
        let mut c = indexed_events(
            &format!(
                "CREATE (:Event {{at: {terminal}}}),
                        (:Event {{at: {earlier}}}),
                        (:Event {{at: 'not a temporal'}})"
            ),
            "at",
        );
        let predicates: Vec<(String, i64)> = [
            ("IS SAME INSTANT", 1),
            ("IS SAME REPRESENTATION", 1),
            ("IS AFTER", 0),
            ("IS NOT AFTER", 2),
        ]
        .into_iter()
        .map(|(op, want)| (format!("n.at {op} {terminal}"), want))
        .collect();
        assert_hints_agree(
            &mut c,
            &["USING SCAN n:Event", "USING INDEX n:Event(at)"],
            &predicates,
        );
    }
}

#[test]
fn date_and_time_bounds_agree_across_scan_and_index_hints() {
    let mut dates = indexed_events(
        "CREATE (:Event {on: date('2020-01-01')}),
                (:Event {on: date('2020-01-02')}),
                (:Event {on: 'not a temporal'})",
        "on",
    );
    assert_hints_agree(
        &mut dates,
        &["USING SCAN n:Event", "USING INDEX n:Event(on)"],
        &[
            ("n.on IS SAME INSTANT date('2020-01-01')", 1),
            ("n.on IS AFTER date('2020-01-01')", 1),
            ("n.on IS NOT AFTER date('2020-01-01')", 1),
            ("n.on IS BEFORE date('2020-01-01')", 0),
            ("n.on IS NOT BEFORE date('2020-01-01')", 2),
        ],
    );

    let mut times = indexed_events(
        "CREATE (:Event {at: time('10:00Z')}),
                (:Event {at: time('11:00+01:00')}),
                (:Event {at: time('12:00Z')})",
        "at",
    );
    assert_hints_agree(
        &mut times,
        &["USING SCAN n:Event", "USING INDEX n:Event(at)"],
        &[
            ("n.at IS SAME INSTANT time('10:00Z')", 2),
            ("n.at IS AFTER time('10:00Z')", 1),
            ("n.at IS NOT AFTER time('10:00Z')", 2),
            ("n.at IS BEFORE time('10:00Z')", 0),
            ("n.at IS NOT BEFORE time('10:00Z')", 3),
        ],
    );
}
