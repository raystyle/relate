//! `GROUP BY ()` is the empty grouping set wherever the `()` pair does not
//! open a key expression -- including directly before a contextual
//! (identifier-spelled) clause word such as `NEXT`.

use super::*;

fn clause_group_by(q: &str) -> Option<GroupBySpec> {
    let stmt = parse(q).unwrap_or_else(|e| panic!("query {q}: {e:?}"));
    stmt.clauses
        .iter()
        .find_map(|c| match c {
            Clause::With(w) => Some(w.group_by.clone()),
            Clause::Return(r) => Some(r.group_by.clone()),
            _ => None,
        })
        .expect("no WITH or RETURN clause")
}

#[test]
fn test_group_by_empty_before_contextual_clause_words() {
    for q in [
        "RETURN count(*) AS c GROUP BY () NEXT RETURN c",
        "RETURN count(*) AS c GROUP BY () next RETURN c",
        "UNWIND [1,2] AS x WITH count(*) AS c GROUP BY () FINISH",
        "UNWIND [1,2] AS x WITH count(*) AS c GROUP BY () FILTER c > 0 RETURN c",
        "UNWIND [1,2] AS x WITH count(*) AS c GROUP BY () LET d = c RETURN d",
        "UNWIND [1,2] AS x WITH count(*) AS c GROUP BY () OFFSET 0 RETURN c",
        "UNWIND [1,2] AS x RETURN count(*) AS c GROUP BY () OFFSET 0",
        "UNWIND [1,2] AS x WITH count(*) AS c GROUP BY () SKIP 0 RETURN c",
        "UNWIND [1,2] AS x RETURN count(*) AS c GROUP BY () UNION RETURN 1 AS c",
    ] {
        assert_eq!(clause_group_by(q), Some(GroupBySpec::Empty), "query: {q}");
    }
}

#[test]
fn test_group_by_parenthesized_key_stays_a_key() {
    for q in [
        "UNWIND [1,2] AS x RETURN x + 0 AS k, count(*) AS c GROUP BY (x) + 1",
        "UNWIND [1,2] AS x RETURN x AS k, count(*) AS c GROUP BY (x)",
        "UNWIND [1,2] AS x RETURN x AS k, count(*) AS c GROUP BY (x) NEXT RETURN k, c",
        "UNWIND [1,2] AS x RETURN x AS k, count(*) AS c GROUP BY (x) OFFSET 0",
    ] {
        let Some(GroupBySpec::Keys(keys)) = clause_group_by(q) else {
            panic!("expected keys for {q}");
        };
        assert_eq!(keys.len(), 1, "query: {q}");
    }
}
