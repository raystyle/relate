//! `PROFILE` plan-shape and differential proofs for string property
//! predicates read in place from the packed records: every spelling lands
//! on the same batched `NodeBytecode` scan, and the answers match the
//! values the rows were created with.

use std::collections::BTreeMap;

use crate::common;

use common::rows::run;
use common::values::string;
use relate::{Connection, Value};

fn people() -> Connection {
    let mut c = common::fixtures::connection();
    run(
        &mut c,
        "CREATE (:P {name: 'héllo wörld'}),
                (:P {name: 'e\u{301}cole'}),
                (:P {name: '2010-03-13'}),
                (:P {name: 'plain'}),
                (:P {name: ''}),
                (:P {name: 7}),
                (:P {})",
    );
    c
}

#[test]
fn string_property_predicates_land_on_the_same_node_bytecode_plan() {
    let mut c = people();
    let mut params = BTreeMap::new();
    params.insert("needle".to_string(), string("wörld"));

    let queries = [
        "MATCH (n:P WHERE n.name CONTAINS 'wörld') RETURN n.name AS name LIMIT 99",
        "MATCH (n:P) WHERE n.name CONTAINS 'wörld' RETURN n.name AS name LIMIT 99",
        "MATCH (n:P) WHERE n.name CONTAINS $needle RETURN n.name AS name LIMIT 99",
        "MATCH (n:P) WHERE 'plain' <> n.name RETURN n.name AS name LIMIT 99",
        "MATCH (n:P) WHERE n.name STARTS WITH '2010' RETURN n.name AS name LIMIT 99",
        "MATCH (n:P) WHERE n.name <> 'plain' RETURN n.name AS name LIMIT 99",
        "MATCH (n:P) WHERE n.name CONTAINS 'wörld' OR n.name <> 'plain' RETURN n.name AS name LIMIT 99",
        "MATCH (n:P) WHERE NOT (n.name CONTAINS 'wörld') RETURN n.name AS name LIMIT 99",
    ];

    for query in queries {
        common::plan::assert_batched_label_scan(&mut c, query, &params);
    }
}

#[test]
fn string_predicates_decide_unicode_empty_missing_and_foreign_rows() {
    let mut c = people();
    let names = |c: &mut Connection, w: &str| -> Vec<Value> {
        c.query(&format!(
            "MATCH (n:P) WHERE {w} RETURN n.name AS name ORDER BY name"
        ))
        .unwrap()
        .rows
        .into_iter()
        .map(|mut r| r.remove(0))
        .collect()
    };
    assert_eq!(
        names(&mut c, "n.name CONTAINS 'wörld'"),
        vec![string("héllo wörld")]
    );
    // Combining characters compare by code point, not by canonical form.
    assert_eq!(
        names(&mut c, "n.name STARTS WITH 'e\u{301}'"),
        vec![string("e\u{301}cole")]
    );
    assert_eq!(names(&mut c, "n.name STARTS WITH '\u{e9}'"), vec![]);
    assert_eq!(names(&mut c, "n.name = ''"), vec![string("")]);
    assert_eq!(
        names(&mut c, "n.name CONTAINS ''").len(),
        5,
        "every string contains the empty string; the integer and the missing name do not"
    );
    assert_eq!(
        names(&mut c, "n.name STARTS WITH '2010-03'"),
        vec![string("2010-03-13")]
    );
    assert_eq!(
        names(&mut c, "n.name = '2010-03-13'"),
        vec![string("2010-03-13")]
    );
    // `<>` keeps the integer (a string never equals it); a missing name is null.
    assert_eq!(
        names(&mut c, "n.name <> 'plain'"),
        vec![
            string(""),
            string("2010-03-13"),
            string("e\u{301}cole"),
            string("héllo wörld"),
            Value::Int(7),
        ]
    );
}
