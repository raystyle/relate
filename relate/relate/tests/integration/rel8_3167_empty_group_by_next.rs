//! REL8-3167: `GROUP BY ()` directly before `NEXT` (or another contextual
//! clause word) is the empty grouping set, not a parenthesized key.

use crate::common;

use common::fixtures::connection;
use common::rows::{column_ints, first_column_ints};

#[test]
fn empty_group_by_before_next_is_the_empty_grouping_set() {
    let mut c = connection();
    assert_eq!(
        column_ints(&mut c, "RETURN count(*) AS c GROUP BY () NEXT RETURN c"),
        vec![1]
    );
    assert_eq!(
        column_ints(
            &mut c,
            "UNWIND [1, 2, 3] AS x RETURN count(*) AS c GROUP BY () next RETURN c + 1 AS d"
        ),
        vec![4]
    );
}

#[test]
fn empty_group_by_before_other_contextual_words() {
    let mut c = connection();
    assert_eq!(
        column_ints(
            &mut c,
            "UNWIND [1, 2, 3] AS x WITH count(*) AS c GROUP BY () FILTER c > 0 RETURN c"
        ),
        vec![3]
    );
    assert_eq!(
        column_ints(
            &mut c,
            "UNWIND [1, 2, 3] AS x WITH count(*) AS c GROUP BY () LET d = c + 1 RETURN d"
        ),
        vec![4]
    );
    assert_eq!(
        column_ints(
            &mut c,
            "UNWIND [1, 2, 3] AS x RETURN count(*) AS c GROUP BY () OFFSET 0"
        ),
        vec![3]
    );
}

#[test]
fn parenthesized_group_key_still_groups_by_the_key() {
    let mut c = connection();
    let r = c
        .query("UNWIND [1, 1, 2] AS x RETURN x AS k, count(*) AS c GROUP BY (x) ORDER BY k")
        .unwrap();
    assert_eq!(first_column_ints(&r), vec![1, 2]);
}
