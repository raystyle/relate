//! Plan item 1.18: the push statements write a label, a key and a
//! relationship type through `quote_ident`; run against a store, every name
//! of the shared hostile corpus lands as exactly that label, key and type.
//! The empty name is refused up front, as `quote_ident` documents.

use super::*;
use crate::push::plan::IdentityField;
use crate::push::wire::PROPS_FIELD;
use relate::{Database, Value};
use relate_test_support::hostile_names::hostile_names;
use relate_test_support::store_names::{db_tokens, Tokens};
use std::collections::BTreeMap;

/// `{name: 1}`: the one-entry map a key, start or end field carries.
fn one(name: &str) -> Value {
    Value::map(BTreeMap::from([(name.to_string(), Value::Int(1))]))
}

/// A write row in the wire contract's own field names.
fn row(name: &str) -> Value {
    Value::map(BTreeMap::from([
        (wire_field(IdentityField::Key).to_string(), one(name)),
        (wire_field(IdentityField::Start).to_string(), one(name)),
        (wire_field(IdentityField::End).to_string(), one(name)),
        (PROPS_FIELD.to_string(), Value::map(BTreeMap::new())),
    ]))
}

#[test]
fn push_statements_round_trip_every_hostile_name() {
    for name in hostile_names() {
        let keyed = [name.clone()];
        let merge = node_merge_statement(&keyed, &name, &keyed, UpdatePolicy::Add);
        if name.is_empty() {
            assert!(merge.is_err(), "the empty name must be refused");
            continue;
        }
        let db = Database::open(":memory:").unwrap();
        let mut conn = db.connect().unwrap();
        let params = BTreeMap::from([(
            ROWS_PARAM.to_string(),
            Value::checked_list(vec![row(&name)]).unwrap(),
        )]);
        conn.query_with_params(&merge.unwrap(), params.clone())
            .unwrap_or_else(|e| panic!("{name:?}: node merge fails: {e}"));
        let endpoint = KeyedEndpoint {
            label: name.clone(),
            merge_key: keyed.to_vec(),
        };
        let rel = rel_statement(
            &name,
            &endpoint,
            &endpoint,
            RelWrite::MergeOnPair,
            UpdatePolicy::Add,
        )
        .unwrap();
        conn.query_with_params(&rel, params)
            .unwrap_or_else(|e| panic!("{name:?}: rel merge fails: {e}"));
        assert_eq!(db_tokens(&db), Tokens::only(&name), "{name:?}");
    }
}
