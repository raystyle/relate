//! The ISO duration text's component grammar, as the reference engine
//! reads it: each half's components appear at most once and in canonical
//! order (`Y M W D` before the `T`, `H M S` after it), and a seconds
//! fraction carries at most nanosecond width. A repeated or reordered
//! component used to sum into the same tier (`P1Y1Y` answered `P2Y`,
//! `PT1S1M` answered `PT1M1S`) and a sub-nanosecond fraction used to
//! truncate to zero (`PT0.0000000001S` answered `PT0S`); every such text
//! is now the reference engine's own parse rejection. The canonical
//! spellings — the week before the day, the mixed control, and the
//! decimal comma — keep parsing.

use crate::common;

use common::fixtures::connection;
use common::rows::{err_text, text};

/// The four reported shapes plus the neighborhood: a repeat in either
/// half, a reorder in either half, the week after the day, and a
/// sub-nanosecond seconds fraction in both duration spellings.
#[test]
fn repeated_reordered_and_sub_nanosecond_duration_texts_error() {
    let mut c = connection();
    for query in [
        "RETURN duration('P1Y1Y') AS c",
        "RETURN duration('P1D1Y') AS c",
        "RETURN duration('PT1S1M') AS c",
        "RETURN duration('PT0.0000000001S') AS c",
        "RETURN duration('PT1H1H') AS c",
        "RETURN duration('P1D1W') AS c",
        "RETURN duration('P2012-02-02T14:37:21.0000000001') AS c",
    ] {
        let err = err_text(c.query(query));
        assert_eq!(
            err, "semantic error: Text cannot be parsed to a Duration",
            "{query}: {err}"
        );
    }
}

/// The controls: the canonical order in both halves (the week's `Y M W D`
/// slot), the mixed sign spelling, the nanosecond-wide fraction, and the
/// decimal comma.
#[test]
fn canonical_duration_spellings_keep_parsing() {
    let mut c = connection();
    for (query, expected) in [
        (
            "RETURN toString(duration('P1Y2M3DT4H5M6.5S')) AS c",
            "P1Y2M3DT4H5M6.5S",
        ),
        ("RETURN toString(duration('P1W1D')) AS c", "P8D"),
        (
            "RETURN toString(duration('P12Y5M-14DT16H')) AS c",
            "P12Y5M-14DT16H",
        ),
        (
            "RETURN toString(duration('PT0.000000001S')) AS c",
            "PT0.000000001S",
        ),
        ("RETURN toString(duration('PT1,5S')) AS c", "PT1.5S"),
    ] {
        assert_eq!(text(&mut c, query), expected, "{query}");
    }
}
