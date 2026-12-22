//! String reads on borrowed record data: `PROFILE` plan-shape and
//! differential proofs for string equality against the record-encoded
//! constant and the grouped
//! `substring(...)` key. Rows mix every storage form of a string (plain,
//! date, datetime and offset-datetime packs, non-ASCII, empty), a missing
//! key and a value of another type.

use std::collections::BTreeMap;

use crate::common;

use common::plan::{assert_batched_label_scan, find_node, plan, served};
use common::rows::{err_text, rows, run, run_with_params};
use common::values::{int, params, string};
use relate::{Connection, Value};

const REGISTRATIONS: [&str; 6] = [
    "2010-04-03 12:11:00",
    "2010-04-03 12:11:00",
    "2011-05-06",
    "2011-05-06T07:08:09.5Z",
    "ñandú-2013",
    "",
];

fn users() -> Connection {
    let mut c = common::fixtures::connection();
    for (i, registration) in REGISTRATIONS.iter().enumerate() {
        let region = [
            "zilina",
            "bratislava",
            "bratislava",
            "ñandú",
            "bratislava",
            "x",
        ][i];
        run(
            &mut c,
            &format!("CREATE (:User {{registration: '{registration}', region: '{region}'}})"),
        );
    }
    // Missing registration, and a user whose properties are not strings.
    run(&mut c, "CREATE (:User {region: 'bratislava'})");
    run(&mut c, "CREATE (:User {registration: 5, region: 7})");
    c
}

fn count(c: &mut Connection, query: &str, p: &BTreeMap<String, Value>) -> i64 {
    let result = run_with_params(c, query, p.clone());
    match result.rows.as_slice() {
        [row] => match row.as_slice() {
            [Value::Int(n)] => *n,
            other => panic!("{query}: expected one count, got {other:?}"),
        },
        other => panic!("{query}: expected one row, got {other:?}"),
    }
}

#[test]
fn string_equality_answers_every_storage_form_and_stays_batched() {
    let mut c = users();
    let none = BTreeMap::new();
    let cases = [
        ("region", "bratislava", 3 + 1),
        ("region", "ñandú", 1),
        ("registration", "2010-04-03 12:11:00", 2),
        ("registration", "2011-05-06", 1),
        ("registration", "2011-05-06T07:08:09.5Z", 1),
        // Same instant, different spelling: not equal as strings.
        ("registration", "2011-05-06 07:08:09.5Z", 0),
        ("registration", "ñandú-2013", 1),
        ("registration", "", 1),
        ("registration", "absent", 0),
    ];
    for (key, lit, expected) in cases {
        let query = format!("MATCH (u:User) WHERE u.{key} = '{lit}' RETURN count(*) AS c");
        assert_eq!(count(&mut c, &query, &none), expected, "{query}");
        // The perturbations answer the same and land on the same plan.
        let p = params(&[("v", string(lit))]);
        let inline = format!("MATCH (u:User {{{key}: '{lit}'}}) RETURN count(*) AS c");
        let by_param = format!("MATCH (u:User) WHERE u.{key} = $v RETURN count(*) AS c");
        let mirrored = format!("MATCH (u:User) WHERE '{lit}' = u.{key} RETURN count(*) AS c");
        let in_node = format!("MATCH (u:User WHERE u.{key} = '{lit}') RETURN count(*) AS c");
        for q in [&inline, &by_param, &mirrored, &in_node] {
            assert_eq!(count(&mut c, q, &p), expected, "{q}");
            assert_batched_label_scan(&mut c, q, &p);
        }
        assert_batched_label_scan(&mut c, &query, &none);
    }
}

#[test]
fn string_inequality_treats_missing_as_null_and_other_types_by_the_evaluator() {
    let mut c = users();
    let none = BTreeMap::new();
    // The 'bratislava' strings fail `<>`; the missing-region row cannot
    // exist here (every user has one), the integer region is a different
    // type the general evaluator decides.
    let ne = count(
        &mut c,
        "MATCH (u:User) WHERE u.region <> 'bratislava' RETURN count(*) AS c",
        &none,
    );
    let not_eq = count(
        &mut c,
        "MATCH (u:User) WHERE NOT (u.region = 'bratislava') RETURN count(*) AS c",
        &none,
    );
    assert_eq!(ne, not_eq);
    assert_eq!(ne, 3 + 1, "zilina, nandu, x and the integer region");
    // A missing key is null: neither side of the test holds.
    let missing = count(
        &mut c,
        "MATCH (u:User) WHERE u.registration <> 'zzz' RETURN count(*) AS c",
        &none,
    );
    assert_eq!(missing, REGISTRATIONS.len() as i64 + 1);
}

fn grouped(c: &mut Connection, query: &str) -> Vec<(Value, i64)> {
    let mut got: Vec<(Value, i64)> = rows(c, query)
        .into_iter()
        .map(|row| match row.as_slice() {
            [key, Value::Int(n)] => (key.clone(), *n),
            other => panic!("{query}: unexpected row {other:?}"),
        })
        .collect();
    got.sort_by_key(|(key, _)| format!("{key:?}"));
    got
}

#[test]
fn grouped_substring_matches_the_general_evaluator_on_every_storage_form() {
    let mut c = common::fixtures::connection();
    for (i, registration) in REGISTRATIONS.iter().enumerate() {
        run(
            &mut c,
            &format!("CREATE (:User {{registration: '{registration}', n: {i}}})"),
        );
    }
    run(&mut c, "CREATE (:User {n: 99})");
    for (start, len) in [
        (0, 4),
        (2, 4),
        (0, 0),
        (1, 100),
        (8, 3),
        (0, 3),
        (1, 2),
        (3, 1),
        (4, 0),
        (4, 1),
        (0, 5),
    ] {
        let borrowed = grouped(
            &mut c,
            &format!(
                "MATCH (u:User) RETURN substring(u.registration, {start}, {len}) AS y, count(*) AS c"
            ),
        );
        // Through a WITH the key is evaluated by the general evaluator.
        let general = grouped(
            &mut c,
            &format!(
                "MATCH (u:User) WITH u.registration AS r \
                 RETURN substring(r, {start}, {len}) AS y, count(*) AS c"
            ),
        );
        assert_eq!(borrowed, general, "substring(.., {start}, {len})");
    }
    let two_args = grouped(
        &mut c,
        "MATCH (u:User) RETURN substring(u.registration, 5) AS y, count(*) AS c",
    );
    let general = grouped(
        &mut c,
        "MATCH (u:User) WITH u.registration AS r RETURN substring(r, 5) AS y, count(*) AS c",
    );
    assert_eq!(two_args, general);

    let years = grouped(
        &mut c,
        "MATCH (u:User) RETURN substring(u.registration, 0, 4) AS y, count(*) AS c",
    );
    let expect = |text: Option<&str>, n| (text.map_or(Value::Null, string), n);
    let mut want = vec![
        expect(Some("2010"), 2),
        expect(Some("2011"), 2),
        expect(Some("ñand"), 1),
        expect(Some(""), 1),
        expect(None, 1),
    ];
    want.sort_by_key(|(key, _)| format!("{key:?}"));
    assert_eq!(years, want);
}

#[test]
fn grouped_substring_of_another_type_keeps_the_builtin_error() {
    let mut c = users();
    let borrowed = err_text(
        c.query("MATCH (u:User) RETURN substring(u.registration, 0, 4) AS y, count(*) AS c"),
    );
    let general = err_text(c.query(
        "MATCH (u:User) WITH u.registration AS r RETURN substring(r, 0, 4) AS y, count(*) AS c",
    ));
    assert_eq!(borrowed, general);
}

#[test]
fn grouped_substring_stays_off_the_walker_with_the_same_perturbations() {
    let mut c = common::fixtures::connection();
    run(
        &mut c,
        "UNWIND range(1, 50) AS i CREATE (:User {registration: '2010-04-03 12:11:00', age: i})",
    );
    let p = params(&[("n", int(4))]);
    let queries = [
        "MATCH (u:User) RETURN substring(u.registration, 0, 4) AS y, count(*) AS c",
        "MATCH (u:User) WHERE u.age > 10 RETURN substring(u.registration, 0, 4) AS y, count(*) AS c",
        "MATCH (u:User WHERE u.age > 10) RETURN substring(u.registration, 0, 4) AS y, count(*) AS c",
        "MATCH (u:User) WHERE 10 < u.age RETURN substring(u.registration, 0, 4) AS y, count(*) AS c",
        "MATCH (u:User) RETURN substring(u.registration, 0, $n) AS y, count(*) AS c",
    ];
    let mut results = Vec::new();
    for query in queries {
        let result = run_with_params(&mut c, &format!("PROFILE {query}"), p.clone());
        let tree = plan(&result);
        assert!(
            served(tree).is_none(),
            "{query}: must not decline to the walker: {tree:?}"
        );
        assert!(
            find_node(tree, "NodeByLabelScan").is_some(),
            "{query}: expected NodeByLabelScan: {tree:?}"
        );
        results.push(result);
    }
    for result in &results[1..] {
        common::plan::assert_same_shape(plan(&results[0]), plan(result));
    }
}

/// `STARTS WITH` runs on the gathered string column: plain strings by their
/// borrowed bytes, packed timestamps decoded inline, a missing key failing
/// and another type left to the evaluator. Every prefix answers as the
/// evaluator does when it is reached through `WITH`, over more rows than
/// one batch holds.
#[test]
fn starts_with_matches_the_general_evaluator_on_every_storage_form() {
    let mut c = users();
    run(
        &mut c,
        "UNWIND range(1, 2500) AS i CREATE (:User {
            registration: CASE i % 4 WHEN 0 THEN '2010-04-03 12:11:00'
                                     WHEN 1 THEN 'ñandú-' + toString(i)
                                     WHEN 2 THEN '2011-05-06' ELSE 'plain ' + toString(i) END,
            region: CASE i % 3 WHEN 0 THEN 'zilina' WHEN 1 THEN 'bratislava' ELSE 'ñandú' END})",
    );
    let none = BTreeMap::new();
    for key in ["registration", "region"] {
        for prefix in [
            "",
            "2010",
            "2010-04-03 12",
            "2011-05-06",
            "2011-05-06T",
            "ñ",
            "ñandú-1",
            "plain",
            "bra",
            "bratislava",
            "bratislavaX",
            "z",
            "7",
        ] {
            let fast = count(
                &mut c,
                &format!(
                    "MATCH (u:User) WHERE u.{key} STARTS WITH '{prefix}' RETURN count(*) AS c"
                ),
                &none,
            );
            let general = count(
                &mut c,
                &format!(
                    "MATCH (u:User) WITH u.{key} AS v WHERE v STARTS WITH '{prefix}' \
                     RETURN count(*) AS c"
                ),
                &none,
            );
            assert_eq!(fast, general, "{key} STARTS WITH '{prefix}'");
            let p = params(&[("v", string(prefix))]);
            for q in [
                format!("MATCH (u:User) WHERE u.{key} STARTS WITH $v RETURN count(*) AS c"),
                format!("MATCH (u:User WHERE u.{key} STARTS WITH '{prefix}') RETURN count(*) AS c"),
                format!(
                    "MATCH (u:User) WHERE u.{key} STARTS WITH '{prefix}' AND u.{key} IS NOT NULL \
                     RETURN count(*) AS c"
                ),
            ] {
                assert_eq!(count(&mut c, &q, &p), fast, "{q}");
                assert_batched_label_scan(&mut c, &q, &p);
            }
            let negated = format!(
                "MATCH (u:User) WHERE NOT (u.{key} STARTS WITH '{prefix}') RETURN count(*) AS c"
            );
            let negated_general = format!(
                "MATCH (u:User) WITH u.{key} AS v WHERE NOT (v STARTS WITH '{prefix}') \
                 RETURN count(*) AS c"
            );
            assert_eq!(
                count(&mut c, &negated, &none),
                count(&mut c, &negated_general, &none),
                "NOT {key} STARTS WITH '{prefix}'"
            );
        }
    }
}

/// Equality and inequality over more rows than one batch, the same
/// answers through the evaluator.
#[test]
fn string_equality_over_many_batches_matches_the_general_evaluator() {
    let mut c = users();
    run(
        &mut c,
        "UNWIND range(1, 3000) AS i CREATE (:User {
            region: CASE i % 5 WHEN 0 THEN 'zilina' WHEN 1 THEN 'bratislava'
                               WHEN 2 THEN 'ñandú' WHEN 3 THEN '' ELSE '2010-04-03' END})",
    );
    let none = BTreeMap::new();
    for lit in ["zilina", "bratislava", "ñandú", "", "2010-04-03", "none"] {
        for op in ["=", "<>"] {
            let fast = count(
                &mut c,
                &format!("MATCH (u:User) WHERE u.region {op} '{lit}' RETURN count(*) AS c"),
                &none,
            );
            let general = count(
                &mut c,
                &format!(
                    "MATCH (u:User) WITH u.region AS v WHERE v {op} '{lit}' RETURN count(*) AS c"
                ),
                &none,
            );
            assert_eq!(fast, general, "region {op} '{lit}'");
        }
    }
}
