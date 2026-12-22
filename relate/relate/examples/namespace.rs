//! Namespace sessions (ADR-0116, ADR-0117): connect with a session
//! namespace, switch it between transactions, and select a namespace with
//! `USE`.
//!
//! Run with `cargo run -p relate --example namespace`.

use relate::{Database, Namespace, Result, Value};

fn main() -> Result<()> {
    let db = Database::open(":memory:")?;

    // The default session namespace is `neo4j`, the user data graph.
    let mut conn = db.connect()?;
    assert_eq!(conn.namespace(), Namespace::Neo4j);
    conn.query("CREATE (:Thing {name: 'relate'})")?;

    // `USE` names a statement's namespace; without it the session namespace
    // applies. The result reports the namespace the statement ran in.
    let result = conn.query("USE neo4j MATCH (t:Thing) RETURN t.name AS name")?;
    assert_eq!(result.rows[0][0], Value::String("relate".into()));
    assert_eq!(result.header.namespace, Namespace::Neo4j);

    // Namespace names match case-insensitively (ADR-0117 §6).
    let mut system = db.connect_namespace("SYSTEM")?;
    assert_eq!(system.namespace(), Namespace::System);
    // `system` runs SHOW commands, administration commands and procedure
    // calls only; it holds no graph data (ADR-0116 §4).
    // It lists the two fixed namespaces callers can name: `neo4j` and
    // `system` (`system_ontologies` is hidden, ADR-0830).
    let databases = system.query("SHOW DATABASES")?;
    assert_eq!(databases.rows.len(), 2);
    assert_eq!(databases.header.namespace, Namespace::System);

    // A typed `Namespace` connects without any name parsing (ADR-0150).
    let typed = db.connect_typed(Namespace::System)?;
    assert_eq!(typed.namespace(), Namespace::System);

    // The session namespace changes only between transactions (ADR-0116 §5).
    conn.set_namespace("system")?;
    let result = conn.query("SHOW DATABASES")?;
    assert_eq!(result.header.namespace, Namespace::System);
    conn.set_namespace("neo4j")?;

    // A hidden namespace answers like a name that never existed
    // (ADR-0830): every way of naming it fails with `Graph not found`.
    let err = conn
        .set_namespace("system_ontologies")
        .expect_err("system_ontologies is hidden");
    assert!(err
        .to_string()
        .ends_with("Graph not found: system_ontologies"));
    assert_eq!(conn.namespace(), Namespace::Neo4j);

    println!(
        "namespaces ok: {} SHOW DATABASES rows on system",
        databases.rows.len()
    );
    Ok(())
}
