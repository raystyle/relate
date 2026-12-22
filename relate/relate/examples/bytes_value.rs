//! The byte array (ADR-0327, ADR-0915): a `Value::Bytes` parameter comes
//! back unchanged inside lists and maps, stamps the `BINARY` column type,
//! stores as a node property and reads back as the same bytes; only a list
//! holding one is refused.
//!
//! Run with `cargo run -p relate --example bytes_value`.

use std::collections::BTreeMap;

use relate::{Database, Error, Result, Value};

fn main() -> Result<()> {
    let db = Database::open(":memory:")?;
    let mut conn = db.connect()?;
    let blob = Value::Bytes(vec![0x00, 0x01, 0xFF].into());
    let params = BTreeMap::from([("b".to_string(), blob.clone())]);

    let result = conn.query_with_params("RETURN $b AS b, [$b] AS l", params.clone())?;
    assert_eq!(result.rows[0][0], blob);
    assert_eq!(result.rows[0][1], Value::List(vec![blob.clone()].into()));
    assert_eq!(result.header.column_types[0], "BINARY");
    println!("round trip ok: {}", result.rows[0][0]);

    conn.query_with_params("CREATE (:Blob {b: $b})", params.clone())?;
    let stored = conn.query("MATCH (n:Blob) RETURN n.b AS b")?;
    assert_eq!(stored.rows[0][0], blob);
    println!("stored and read back: {}", stored.rows[0][0]);

    match conn.query_with_params("CREATE (:Blob {bs: [$b]})", params) {
        Err(Error::TypeError(detail)) => println!("list rejected: {detail}"),
        other => panic!("a list holding a byte array must be a TypeError, got {other:?}"),
    }
    let count = conn.query("MATCH (n:Blob) RETURN count(n) AS c")?;
    assert_eq!(count.rows[0][0], Value::Int(1));
    Ok(())
}
