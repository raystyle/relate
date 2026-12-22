//! The ISO 8601 `T` designator on a time string: the reference engine's
//! time patterns admit it — the `time` pattern case-insensitively, the
//! `localtime` pattern uppercase only (live Neo4j 2026.11.0:
//! `localtime('T10:15')` → `10:15`, `time('T101530')` → `10:15:30Z`).
//! A doubled or bare designator stays the kind's own parse rejection,
//! and the datetime kinds' `T`-separated bodies are untouched.

use crate::common;

use common::fixtures::connection;
use common::rows::{err_text, scalar_one};

/// The reported shapes plus the neighborhood: both kinds' extended and
/// compact forms, the case rules, and the offset-carrying spellings —
/// each parses to the value its designator-free control names.
#[test]
fn time_strings_may_carry_the_t_designator() {
    let mut c = connection();
    for (prefixed, control) in [
        ("localtime('T10:15')", "localtime('10:15')"),
        ("time('T101530')", "time('101530')"),
        ("time('T10:15')", "time('10:15')"),
        ("time('T10:15Z')", "time('10:15Z')"),
        // The `time` pattern is case-insensitive; the designator rides
        // the offset-carrying spellings too.
        ("time('t101530')", "time('101530')"),
        ("time('T10:15+01:00')", "time('10:15+01:00')"),
        ("time('T2140-02')", "time('2140-02')"),
    ] {
        assert_eq!(
            scalar_one(&mut c, &format!("RETURN {prefixed} AS c")),
            scalar_one(&mut c, &format!("RETURN {control} AS c")),
            "{prefixed}"
        );
    }
}

/// The rejections the rule keeps: the `localtime` pattern admits the
/// uppercase designator only, and one designator is the whole rule — a
/// doubled or bare designator is the kind's own unparseable text.
#[test]
fn time_string_designator_rejections_match_the_reference() {
    let mut c = connection();
    for (query, rejection) in [
        (
            "RETURN localtime('t10:15') AS c",
            "syntax error: Text cannot be parsed to a LocalTime",
        ),
        (
            "RETURN time('TT10:15') AS c",
            "syntax error: Text cannot be parsed to a Time",
        ),
        (
            "RETURN time('T') AS c",
            "syntax error: Text cannot be parsed to a Time",
        ),
        (
            "RETURN localtime('TT10:15') AS c",
            "syntax error: Text cannot be parsed to a LocalTime",
        ),
    ] {
        let err = err_text(c.query(query));
        assert_eq!(err, rejection, "{query}: {err}");
    }
}
