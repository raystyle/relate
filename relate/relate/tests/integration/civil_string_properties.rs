//! ADR-0909 decision 2, end to end: a date or datetime string stored in the
//! packed record as a civil pack answers equality and range predicates
//! exactly as the same strings answer as text. The expected rows are the
//! plain-string comparison, computed on the original strings.

use crate::common;

use common::fixtures::connection;
use common::rows::column_ints;

const VALUES: [&str; 9] = [
    "2010-03-13",
    "2010-03-14",
    "2010-03-13 10:11:12",
    "2010-03-13T10:11:12.5",
    "2010-03-13T10:11:13",
    "2010-03-13T10:11:12.5Z",
    "2010-03-13T10:11:12+05:30",
    "not a date",
    "2010-02-30",
];

/// Each comparison operator, spelled as the query text and as the
/// comparator the plain-string oracle applies: the one table both read.
type Comparator = fn(&str, &str) -> bool;

const OPERATORS: [(&str, Comparator); 6] = [
    ("=", |v, bound| v == bound),
    ("<", |v, bound| v < bound),
    ("<=", |v, bound| v <= bound),
    (">", |v, bound| v > bound),
    (">=", |v, bound| v >= bound),
    ("<>", |v, bound| v != bound),
];

#[test]
fn packed_strings_compare_like_plain_strings() {
    let mut c = connection();
    for (i, v) in VALUES.iter().enumerate() {
        c.query(&format!("CREATE (:Event {{id: {i}, at: '{v}'}})"))
            .unwrap();
    }
    for bound in VALUES {
        for (op, holds) in OPERATORS {
            let got = column_ints(
                &mut c,
                &format!("MATCH (n:Event) WHERE n.at {op} '{bound}' RETURN n.id AS id ORDER BY id"),
            );
            let want: Vec<i64> = VALUES
                .iter()
                .enumerate()
                .filter(|(_, v)| holds(v, bound))
                .map(|(i, _)| i as i64)
                .collect();
            assert_eq!(got, want, "n.at {op} '{bound}'");
        }
    }
}
