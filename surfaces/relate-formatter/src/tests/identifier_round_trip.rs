//! Identifier round trip for the formatter's two Cypher writers (plan item
//! 1.18), over the shared hostile-name corpus: `cypher_identifier` (labels,
//! relationship types, keys in recordings and values) and `.mode cypher`
//! (property keys of exported rows). Both are replayed in an in-memory
//! database and must store exactly the name they were given.

use super::*;
use relate::Database;
use relate_core::is_unsafe_output_char;
use relate_test_support::hostile_names::hostile_names;
use relate_test_support::store_names::{db_tokens, Tokens};

#[test]
fn cypher_identifier_round_trips_every_name_as_label_type_and_key() {
    for name in hostile_names() {
        let id = cypher_identifier(&name);
        let db = Database::open(":memory:").unwrap();
        db.connect()
            .unwrap()
            .query(&format!("CREATE (a:{id} {{{id}: 1}})-[:{id}]->(b)"))
            .unwrap_or_else(|e| panic!("{name:?} rendered {id:?} does not parse: {e}"));
        assert_eq!(db_tokens(&db), Tokens::only(&name), "{name:?}");
    }
}

/// What replaying `.mode cypher` output for a row keyed `name` leaves in a
/// store: its property keys, or the error the replay raised.
fn replayed_keys(name: &str) -> Result<Vec<String>, String> {
    let cols = vec![name.to_string()];
    let script = render(Mode::Cypher, &cols, &[vec![CypherValue::Int(7)]]);
    let db = Database::open(":memory:").unwrap();
    db.connect()
        .unwrap()
        .query(script.trim())
        .map_err(|e| e.to_string())?;
    Ok(db_tokens(&db).keys)
}

/// A key holding an output-unsafe character (a control, a bidi or format
/// character) is written as a braced escape inside backticks, and the lexer
/// decodes no escapes in a backticked name, so the replay stores the escape
/// text: REL8-4061. Pinned both ways: every such name must still fail (a fix
/// deletes this predicate), and no other name may.
fn pinned_mode_cypher_failure(name: &str) -> bool {
    name.chars().any(is_unsafe_output_char)
}

#[test]
fn mode_cypher_keys_round_trip_except_the_pinned_failures() {
    let names = hostile_names();
    assert!(
        names.iter().any(|n| pinned_mode_cypher_failure(n)),
        "the corpus lost its control-character names: the pin would be vacuous"
    );
    for name in names {
        let replay = replayed_keys(&name);
        if pinned_mode_cypher_failure(&name) {
            // Stored as the escape text: a different key, not the name.
            assert_ne!(
                replay.as_deref(),
                Ok(std::slice::from_ref(&name)),
                "{name:?} now round-trips through .mode cypher: delete the REL8-4061 pin"
            );
        } else {
            assert_eq!(
                replay.as_deref(),
                Ok(std::slice::from_ref(&name)),
                "{name:?}"
            );
        }
    }
}
