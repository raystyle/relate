//! The UUID kind (ADR-0747): a `Value::Uuid` parameter comes back with its
//! kind intact and stamps the `UUID` column type, a UUID property stores
//! and re-reads, and the plain wire form is the canonical hyphenated
//! string.
//!
//! Run with `cargo run -p relate --example uuid_value`.

use std::collections::BTreeMap;

use relate::{uuid_hyphenated, uuid_parse, Database, Result, Value};

fn main() -> Result<()> {
    let db = Database::open(":memory:")?;
    let mut conn = db.connect()?;
    // One identity, bound once — the bits the parameter carries and the
    // text the wire assertion spells derive from the same parse.
    let bits = uuid_parse("550e8400-e29b-41d4-a716-446655440000").expect("canonical uuid text");
    let u = Value::Uuid(bits);
    let params = BTreeMap::from([("u".to_string(), u.clone())]);

    let result = conn.query_with_params("RETURN $u AS u", params.clone())?;
    assert_eq!(result.rows[0][0], u);
    assert_eq!(result.header.column_types, ["UUID"]);

    conn.query_with_params("CREATE (:X {u: $u})", params)?;
    let result = conn.query("MATCH (n:X) RETURN n.u AS u")?;
    assert_eq!(result.rows[0][0], u);
    assert_eq!(result.header.column_types, ["UUID"]);

    let envelope = relate::query_result_to_wire(&result)?;
    assert_eq!(envelope["rows"][0]["u"], uuid_hyphenated(bits));
    println!("uuid kind, stamp and wire form round-tripped");
    Ok(())
}
