//! `CALL db.awaitIndex(indexName, timeOutSeconds)`: the listed procedure is
//! callable. Indexes build with the statement that creates them, so a name
//! `SHOW INDEXES` lists returns at once with no rows; a name no index carries
//! is a `NoSuchIndex` refusal, never `ProcedureNotFound` and never a silent
//! success.

use crate::common;

use relate::Database;

use common::rows::err_text;

#[test]
fn a_listed_index_returns_at_once_and_an_unknown_name_is_refused() {
    let db = Database::open(":memory:").unwrap();
    let mut conn = db.connect().unwrap();
    conn.query("CREATE INDEX person_name FOR (n:Person) ON (n.name)")
        .unwrap();
    for call in [
        "CALL db.awaitIndex('person_name')",
        "CALL db.awaitIndex('person_name', 5)",
    ] {
        let result = conn.query(call).unwrap();
        assert!(result.rows.is_empty(), "{call}");
    }
    let text = err_text(conn.query("CALL db.awaitIndex('no_such_index')"));
    assert!(text.contains("NoSuchIndex"), "{text}");
    assert!(!text.contains("ProcedureNotFound"), "{text}");
}
