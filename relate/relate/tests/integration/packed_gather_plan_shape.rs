//! `PROFILE` plan-shape and differential proofs for numeric property
//! predicates reading through the typed column gather: every spelling
//! lands on the same batched `NodeBytecode` scan, and rows the column
//! cannot decide (missing key, other type) still answer correctly.

use std::collections::BTreeMap;

use crate::common;

use common::rows::{rows, run};
use common::values::string;
use relate::{Connection, Value};

fn people() -> Connection {
    let mut c = common::fixtures::connection();
    run(
        &mut c,
        "CREATE (:P {name: 'a', age: 10, score: 1.5}),
                (:P {name: 'b', age: 20, score: 2.5}),
                (:P {name: 'c', age: 30, score: 3.5}),
                (:P {name: 'd', age: 20.0, score: 4}),
                (:P {name: 'e', age: 'old', score: 'high'}),
                (:P {name: 'f'})",
    );
    c
}

fn names(c: &mut Connection, query: &str, params: &BTreeMap<String, Value>) -> Vec<Value> {
    c.query_with_params(&format!("{query} ORDER BY name"), params.clone())
        .unwrap()
        .rows
        .into_iter()
        .map(|mut r| r.remove(0))
        .collect()
}

#[test]
fn numeric_property_predicates_land_on_the_same_node_bytecode_plan() {
    let mut c = people();
    let mut params = BTreeMap::new();
    params.insert("lim".to_string(), Value::Int(15));

    let queries = [
        "MATCH (n:P WHERE n.age > 15) RETURN n.name AS name LIMIT 99",
        "MATCH (n:P) WHERE n.age > 15 RETURN n.name AS name LIMIT 99",
        "MATCH (n:P) WHERE n.age > $lim RETURN n.name AS name LIMIT 99",
        "MATCH (n:P) WHERE 15 < n.age RETURN n.name AS name LIMIT 99",
        "MATCH (n:P) WHERE n.age > 25 OR n.age < 12 RETURN n.name AS name LIMIT 99",
        "MATCH (n:P) WHERE NOT (n.age <= 15) RETURN n.name AS name LIMIT 99",
        "MATCH (n:P) WHERE n.score >= 2.5 RETURN n.name AS name LIMIT 99",
    ];

    for query in queries {
        common::plan::assert_batched_label_scan(&mut c, query, &params);
    }
}

#[test]
fn rows_the_column_cannot_decide_answer_like_the_evaluator() {
    let mut c = people();
    let params = BTreeMap::new();
    let q = |c: &mut Connection, w: &str| {
        names(
            c,
            &format!("MATCH (n:P) WHERE {w} RETURN n.name AS name"),
            &params,
        )
    };
    // The float 20.0 and the string are side-list rows; both decide as the evaluator does (a string is unequal to 20).
    assert_eq!(
        q(&mut c, "n.age >= 20"),
        vec![string("b"), string("c"), string("d")]
    );
    assert_eq!(q(&mut c, "n.age = 20"), vec![string("b"), string("d")]);
    assert_eq!(
        q(&mut c, "n.age <> 20"),
        vec![string("a"), string("c"), string("e")]
    );
    assert_eq!(
        q(&mut c, "n.score > 2"),
        vec![string("b"), string("c"), string("d")]
    );
    assert_eq!(
        rows(&mut c, "MATCH (n:P) WHERE n.age < 0 RETURN n.name").len(),
        0
    );
}

#[test]
fn null_tests_read_the_record_and_agree_with_the_evaluator() {
    let mut c = people();
    let params = BTreeMap::new();

    for query in [
        "MATCH (n:P) WHERE n.age IS NOT NULL RETURN n.name AS name LIMIT 99",
        "MATCH (n:P) WHERE n.age IS NULL RETURN n.name AS name LIMIT 99",
        "MATCH (n:P) WHERE n.nothing IS NULL RETURN n.name AS name LIMIT 99",
    ] {
        common::plan::assert_batched_label_scan(&mut c, query, &params);
    }

    // Every kind of stored value is present; only the missing key is null.
    let present = names(
        &mut c,
        "MATCH (n:P) WHERE n.age IS NOT NULL RETURN n.name AS name",
        &params,
    );
    assert_eq!(
        present,
        ["a", "b", "c", "d", "e"].map(string).to_vec(),
        "the int, float and string ages are all present"
    );
    let absent = names(
        &mut c,
        "MATCH (n:P) WHERE n.age IS NULL RETURN n.name AS name",
        &params,
    );
    assert_eq!(absent, vec![string("f")]);
    let never = names(
        &mut c,
        "MATCH (n:P) WHERE n.nothing IS NULL RETURN n.name AS name",
        &params,
    );
    assert_eq!(never.len(), 6, "a key no record holds is null on every row");
    let none = names(
        &mut c,
        "MATCH (n:P) WHERE n.nothing IS NOT NULL RETURN n.name AS name",
        &params,
    );
    assert!(none.is_empty());
}
