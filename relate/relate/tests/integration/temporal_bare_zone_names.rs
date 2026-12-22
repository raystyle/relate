//! The tz database's single-word names are named zones (ADR-0856), probed
//! against Neo4j 2026.10.2 community: `Japan`, `CET`, `UTC` and `GMT` are
//! accepted and keep their name through rendering, `.timezone`, the map
//! constructor, arithmetic across zones and a store reopen; `EST` — a
//! short id the reference engine refuses as a region — is rejected.

use crate::common;

use relate::Database;
use relate_test_support::uri;

use common::fixtures::connection;
use common::rows::{err_text, text};

#[test]
fn single_word_regions_render_and_answer_as_named_zones() {
    let mut c = connection();
    for (zone, rendered) in [
        ("Japan", "2024-03-10T12:00:00+09:00[Japan]"),
        ("CET", "2024-03-10T12:00:00+01:00[CET]"),
        ("UTC", "2024-03-10T12:00:00Z[UTC]"),
        ("GMT", "2024-03-10T12:00:00Z[GMT]"),
    ] {
        assert_eq!(
            text(
                &mut c,
                &format!("RETURN toString(datetime('2024-03-10T12:00[{zone}]'))")
            ),
            rendered,
            "{zone} literal"
        );
        assert_eq!(
            text(
                &mut c,
                &format!("RETURN datetime('2024-03-10T12:00[{zone}]').timezone")
            ),
            zone,
            "{zone} .timezone"
        );
        assert_eq!(
            text(
                &mut c,
                &format!(
                    "RETURN datetime({{year: 2024, month: 3, day: 10, hour: 12, timezone: '{zone}'}}).timezone"
                )
            ),
            zone,
            "{zone} map key"
        );
    }
}

#[test]
fn a_single_word_region_works_across_zones_in_arithmetic() {
    let mut c = connection();
    let days = text(
        &mut c,
        "RETURN toString(duration.inDays(datetime('2024-03-10T12:00[Japan]'), \
         datetime('2024-03-31T12:00[Europe/Berlin]'))) AS x",
    );
    assert_eq!(days, "P21D");
}

#[test]
fn a_refused_short_id_is_rejected() {
    let mut c = connection();
    for query in [
        "RETURN datetime('2024-03-10T12:00[EST]') AS x",
        "RETURN datetime({year: 2024, timezone: 'EST'}) AS x",
    ] {
        let err = err_text(c.query(query));
        assert!(err.contains("unknown timezone"), "{query}: {err}");
    }
}

#[test]
fn a_stored_single_word_zone_survives_a_reopen_with_its_name() {
    let dir = tempfile::tempdir().unwrap();
    let store = uri(dir.path());
    {
        let db = Database::open(store).unwrap();
        let mut conn = db.connect().unwrap();
        conn.query("CREATE (n {d: datetime({year: 2024, month: 3, day: 10, hour: 12, timezone: 'Japan'})})")
            .unwrap();
    }
    let db = Database::open(store).unwrap();
    assert_eq!(
        text(&mut db.connect().unwrap(), "MATCH (n) RETURN n.d.timezone"),
        "Japan"
    );
}
