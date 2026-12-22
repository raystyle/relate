//! `PROFILE` plan-shape and differential proofs for `NodeBytecode` case-folding
//! (`toLower`/`toUpper`, REL8-2218).

use std::collections::BTreeMap;

use crate::common;

use common::plan::{find_node, plan, served};
use common::rows::{rows, run};
use common::values::string;
use relate::{Connection, Value};
use relate_model::wire::plan_keys;

fn cities() -> Connection {
    let mut c = common::fixtures::connection();
    run(
        &mut c,
        "CREATE (:City {name: 'Berlin', alt: 'berlin'}),
                (:City {name: 'BERLIN', alt: 'Hamburg'}),
                (:City {name: 'München', alt: 'münchen'}),
                (:City {name: 'straße', alt: 'STRASSE'}),
                (:City {name: 'Alpha', alt: 'alpha'}),
                (:City {alt: 'missing'})",
    );
    c
}

#[test]
fn case_fold_node_predicates_stay_batched_on_node_bytecode() {
    let mut c = cities();
    let mut params = BTreeMap::new();
    params.insert("q".to_string(), Value::String("Berlin".into()));
    params.insert("sub".to_string(), Value::String("ERL".into()));

    let queries = [
        "MATCH (n:City) WHERE toLower(n.name) = 'berlin' RETURN n.name AS name LIMIT 99",
        "MATCH (n:City) WHERE toLower(n.name) = toLower($q) RETURN n.name AS name LIMIT 99",
        "MATCH (n:City) WHERE 'berlin' = toLower(n.name) RETURN n.name AS name LIMIT 99",
        "MATCH (n:City) WHERE toLower(n.name) CONTAINS 'ber' RETURN n.name AS name LIMIT 99",
        "MATCH (n:City) WHERE toUpper(n.name) CONTAINS toUpper($sub) RETURN n.name AS name LIMIT 99",
        "MATCH (n:City) WHERE toLower(n.name) = toLower(n.alt) RETURN n.name AS name LIMIT 99",
        "MATCH (n:City) WHERE toLower(n.name) = 'berlin' OR toUpper(n.name) STARTS WITH 'ALP' RETURN n.name AS name LIMIT 99",
        "MATCH (n:City) WHERE NOT (toLower(n.name) = 'berlin') RETURN n.name AS name LIMIT 99",
        "MATCH (n:City WHERE toLower(n.name) = 'berlin') RETURN n.name AS name LIMIT 99",
    ];

    for query in queries {
        let result = c
            .query_with_params(&format!("PROFILE {query}"), params.clone())
            .unwrap();
        let tree = plan(&result);
        assert!(
            served(tree).is_none(),
            "{query}: case-fold predicate must not decline to the walker: {tree:?}"
        );
        let scan = find_node(tree, "NodeByLabelScan")
            .unwrap_or_else(|| panic!("{query}: expected NodeByLabelScan: {tree:?}"));
        assert_eq!(
            common::plan::wire_arg(scan, plan_keys::BATCHED),
            Some(Value::Bool(true)),
            "{query}: scan/filter chain must stay batched on NodeBytecode"
        );
    }
}

#[test]
fn case_fold_queries_answer_ascii_unicode_and_case_mismatch_correctly() {
    let mut c = cities();
    let mut params = BTreeMap::new();
    params.insert("q".to_string(), Value::String("Berlin".into()));

    let got = c
        .query_with_params(
            "MATCH (n:City) WHERE toLower(n.name) = toLower($q) RETURN n.name AS name ORDER BY name",
            params,
        )
        .unwrap()
        .rows;
    assert_eq!(got, vec![vec![string("BERLIN")], vec![string("Berlin")]]);

    // Uppercase literal against toLower() must match nothing.
    let mismatch = rows(
        &mut c,
        "MATCH (n:City) WHERE toLower(n.name) = 'Berlin' RETURN n.name AS name",
    );
    assert!(mismatch.is_empty());

    // Unicode ß -> SS expansion must still work via fallback.
    let unicode = rows(
        &mut c,
        "MATCH (n:City) WHERE toUpper(n.name) = n.alt RETURN n.name AS name",
    );
    assert_eq!(unicode, vec![vec![string("straße")]]);

    // Unfolded left STARTS WITH folded right: 'Berlin' STARTS WITH toLower('BER') is false.
    let mirrored_sw = rows(
        &mut c,
        "RETURN 'Berlin' STARTS WITH toLower('BER') AS a, 'berlin' STARTS WITH toLower('BER') AS b",
    );
    assert_eq!(
        mirrored_sw,
        vec![vec![Value::Bool(false), Value::Bool(true)]]
    );
}
