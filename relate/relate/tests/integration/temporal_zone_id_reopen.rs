//! A stored datetime whose zone id is a `GMT`/`UTC`-prefixed fixed-offset
//! spelling (`GMT+03:00` — written through the map constructor, the wire,
//! or an earlier version's literal) must survive a store reopen: the
//! WAL's tagged-JSON decode replays the stored ISO string, and the decode
//! entry never re-applies the Cypher literal's zone-spelling gate. A
//! regression here is an availability bug: one stored property locks the
//! whole store out at open.

use relate::{Database, Value};
use relate_test_support::uri;

/// Write a `GMT+03:00`-zoned datetime through the map constructor (the
/// literal spelling `datetime('…[GMT+03:00]')` is rejected, by design),
/// reopen the store, and read the value back unchanged — rendering,
/// arithmetic resolution and equality all included.
#[test]
fn a_stored_prefixed_zone_datetime_survives_a_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let store = uri(dir.path());
    {
        let db = Database::open(store).unwrap();
        let mut conn = db.connect().unwrap();
        conn.query(
            "CREATE (n {d: datetime({year: 2025, month: 3, day: 10, timezone: 'GMT+03:00'})})",
        )
        .unwrap();
    }
    let db = Database::open(store).unwrap();
    let mut conn = db.connect().unwrap();
    let rows = conn
        .query(
            "MATCH (n) RETURN toString(n.d) AS d, \
             toString(n.d + duration('PT1H')) AS shifted, \
             n.d = datetime({year: 2025, month: 3, day: 10, timezone: 'GMT+03:00'}) AS eq",
        )
        .unwrap()
        .rows;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0],
        [
            Value::String("2025-03-10T00:00:00+03:00[GMT+03:00]".into()),
            Value::String("2025-03-10T01:00:00+03:00[GMT+03:00]".into()),
            Value::Bool(true),
        ]
    );
}
