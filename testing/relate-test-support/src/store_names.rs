//! What a store reports about its names (plan item 1.18): the one reader the
//! identifier round-trip suites share, so a catalog projection is spelled
//! once. Pairs with [`hostile_names`](crate::hostile_names).

use relate::{Connection, Database, Value};

/// The labels, relationship types and property keys of a store, each as the
/// engine reports them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tokens {
    /// `db.labels()`.
    pub labels: Vec<String>,
    /// `db.relationshipTypes()`.
    pub types: Vec<String>,
    /// `db.propertyKeys()`.
    pub keys: Vec<String>,
}

impl Tokens {
    /// The tokens of a store that holds exactly the one name as a label, a
    /// type and a key.
    pub fn only(name: &str) -> Self {
        let one = vec![name.to_string()];
        Tokens {
            labels: one.clone(),
            types: one.clone(),
            keys: one,
        }
    }
}

/// The first column of `query`'s rows as strings; any other cell type is a
/// test bug and panics with the cell.
pub fn column_strings(conn: &mut Connection, query: &str) -> Vec<String> {
    let result = conn
        .query(query)
        .unwrap_or_else(|e| panic!("query failed: {e}\n{query}"));
    result
        .rows
        .iter()
        .map(|row| match &row[0] {
            Value::String(text) => text.to_string(),
            other => panic!("expected a string in the first column, got {other:?}"),
        })
        .collect()
}

/// The tokens `conn`'s store reports.
pub fn tokens(conn: &mut Connection) -> Tokens {
    Tokens {
        labels: column_strings(conn, "CALL db.labels() YIELD label RETURN label"),
        types: column_strings(
            conn,
            "CALL db.relationshipTypes() YIELD relationshipType RETURN relationshipType",
        ),
        keys: column_strings(
            conn,
            "CALL db.propertyKeys() YIELD propertyKey RETURN propertyKey",
        ),
    }
}

/// The tokens a fresh connection of `db` reports.
pub fn db_tokens(db: &Database) -> Tokens {
    tokens(&mut db.connect().expect("a connection to the store"))
}
