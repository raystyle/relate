//! POINT index contract through the public Rust API (ADR-0549): indexed
//! bbox and radius seeks answer through the R-tree postings, and a
//! file-backed reopen keeps them correct (postings are derived state,
//! rebuilt from the replayed graph at open).

use crate::common;

use common::fixtures::connection;
use common::rows::{column_ints, count, run};
use common::values::{list, map, params};
use relate::{Connection, Database, Value};
use relate_test_support::uri;

/// Haversine ground truth's radius, the one the engine's residual uses
/// (`relate_executor::spatial::EARTH_RADIUS_METERS` is crate-private, so
/// this test crate carries the canonical copy once).
const EARTH_RADIUS_METERS: f64 = 6_378_140.0;

fn near_point_queries(c: &mut Connection) {
    let rows = c
        .query(
            "MATCH (n:P) WHERE point.withinBBox(n.loc, point({x: 0, y: 0}), point({x: 2, y: 2})) \
             RETURN n.id AS id",
        )
        .unwrap();
    assert_eq!(rows.rows, vec![vec![Value::String("near".into())]]);
    let rows = c
        .query(
            "MATCH (n:P) WHERE point.distance(n.loc, point({x: 0, y: 0})) < 2.0 \
             RETURN n.id AS id",
        )
        .unwrap();
    assert_eq!(rows.rows, vec![vec![Value::String("near".into())]]);
}

#[test]
fn point_index_answers_bbox_and_radius() {
    let mut c = Database::open(":memory:").unwrap().connect().unwrap();
    c.query(
        "CREATE (:P {id: 'near', loc: point({x: 1.0, y: 1.0})}), \
                (:P {id: 'far', loc: point({x: 9.0, y: 9.0})})",
    )
    .unwrap();
    c.query("CREATE POINT INDEX locIndex FOR (n:P) ON (n.loc)")
        .unwrap();
    near_point_queries(&mut c);
}

#[test]
fn point_index_seek_correct_after_file_reopen() {
    let dir = tempfile::tempdir().unwrap();
    {
        let db = Database::open(uri(dir.path())).unwrap();
        let mut c = db.connect().unwrap();
        c.query(
            "CREATE (:P {id: 'near', loc: point({x: 1.0, y: 1.0})}), \
                    (:P {id: 'far', loc: point({x: 50.0, y: 50.0})})",
        )
        .unwrap();
        c.query("CREATE POINT INDEX locIndex FOR (n:P) ON (n.loc)")
            .unwrap();
    }
    let db = Database::open(uri(dir.path())).unwrap();
    let mut c = db.connect().unwrap();
    near_point_queries(&mut c);
}

/// The corpus distance predicate: `point.distance(n.geo, origin) [op] radius`.
fn distance_seek(origin: &str, radius: f64, op: &str) -> String {
    format!("point.distance(n.geo, {origin}) {op} {radius}")
}

/// [`distance_seek`] with `+ 0`: the arithmetic defeats the POINT-index
/// seek, so the general path answers — the control beside an indexed run.
fn distance_scan(origin: &str, radius: f64, op: &str) -> String {
    format!("point.distance(n.geo, {origin}) + 0 {op} {radius}")
}

fn create_corpus_graph(c: &mut Connection) {
    run(
        c,
        "CREATE (:A {id: 1, geo: point({longitude: 0, latitude: 89})}), \
                (:A {id: 2, geo: point({longitude: 0, latitude: 70})}), \
                (:A {id: 3, geo: point({longitude: 0, latitude: 0})})",
    );
}

/// The corpus table, haversine ground truth (README of finding 41). The
/// 11,021 km distance of the 89°N point from (0°,-10°) is past a quarter
/// circumference; a POINT index used to answer only 2 and 3 there.
#[test]
fn wgs84_distance_seek_past_a_quarter_circumference_matches_the_scan() {
    let mut c = connection();
    create_corpus_graph(&mut c);
    let cases: &[(&str, f64, &str, &[i64])] = &[
        (
            "point({longitude: 0, latitude: -10})",
            12_000_000.0,
            "<",
            &[1, 2, 3],
        ),
        (
            "point({longitude: 0, latitude: -10})",
            12_000_000.0,
            "<=",
            &[1, 2, 3],
        ),
        (
            "point({longitude: 0, latitude: -60})",
            19_000_000.0,
            "<",
            &[1, 2, 3],
        ),
        // Below a quarter circumference the band still prunes correctly.
        (
            "point({longitude: 0, latitude: -10})",
            10_000_000.0,
            "<",
            &[2, 3],
        ),
        (
            "point({longitude: 0, latitude: 10})",
            12_000_000.0,
            "<",
            &[1, 2, 3],
        ),
    ];
    let statement =
        |predicate: String| format!("MATCH (n:A) WHERE {predicate} RETURN n.id AS id ORDER BY id");
    // Before the index exists only the general path can answer: pin the
    // table there independently of the seek.
    for (origin, radius, op, want) in cases {
        let stmt = statement(distance_scan(origin, *radius, op));
        assert_eq!(column_ints(&mut c, &stmt), *want, "scan: {stmt}");
    }
    run(&mut c, "CREATE POINT INDEX geo41 FOR (n:A) ON (n.geo)");
    for (origin, radius, op, want) in cases {
        let indexed = statement(distance_seek(origin, *radius, op));
        assert_eq!(column_ints(&mut c, &indexed), *want, "seek: {indexed}");
        let control = statement(distance_scan(origin, *radius, op));
        assert_eq!(
            column_ints(&mut c, &control),
            *want,
            "control (no seek): {control}"
        );
    }
}

/// Haversine ground truth over the same radius constants the engine's
/// residual uses — the oracle for this class is the formula, not live
/// Neo4j (which disagrees with its own scans past a quarter
/// circumference).
/// Points are `[longitude, latitude]` pairs in degrees.
fn haversine_m(a: [f64; 2], b: [f64; 2]) -> f64 {
    let (lat1, lat2) = (a[1].to_radians(), b[1].to_radians());
    let alpha = ((lat2 - lat1) / 2.0).sin().powi(2)
        + lat1.cos() * lat2.cos() * ((b[0] - a[0]).to_radians() / 2.0).sin().powi(2);
    EARTH_RADIUS_METERS * 2.0 * alpha.sqrt().atan2((1.0 - alpha).sqrt())
}

/// The corpus's 400-point scan shape: two fifths of the points sit near a
/// pole, and radii reach half a circumference. The indexed seek must
/// answer exactly the haversine count.
#[test]
fn wgs84_distance_seek_matches_haversine_up_to_half_a_circumference() {
    use relate_test_support::rng::Rng;
    let mut rng = Rng(0x5eed_0041);
    let mut pts = Vec::new();
    for i in 0..400 {
        let lon = (rng.unit() * 2.0 - 1.0) * 180.0;
        let lat = if i % 5 < 2 {
            let edge = rng.unit() * 5.0;
            if i % 2 == 0 {
                90.0 - edge
            } else {
                -90.0 + edge
            }
        } else {
            (rng.unit() * 2.0 - 1.0) * 90.0
        };
        pts.push((lon, lat));
    }
    let mut c = connection();
    let points = list(
        pts.iter()
            .map(|(lon, lat)| {
                map(&[
                    ("longitude", Value::Float(*lon)),
                    ("latitude", Value::Float(*lat)),
                ])
            })
            .collect(),
    );
    c.query_with_params(
        "UNWIND $points AS p \
         CREATE (:G {geo: point({longitude: p.longitude, latitude: p.latitude})})",
        params(&[("points", points)]),
    )
    .unwrap();
    run(&mut c, "CREATE POINT INDEX g41 FOR (n:G) ON (n.geo)");
    let half = std::f64::consts::PI * EARTH_RADIUS_METERS;
    for _ in 0..20 {
        // One rounding policy: the origin is rounded once to the nine
        // decimals the statement renders, and the oracle measures from
        // that same pair.
        let round9 = |v: f64| (v * 1e9).round() / 1e9;
        let origin_pair = [
            round9((rng.unit() * 2.0 - 1.0) * 180.0),
            round9((rng.unit() * 2.0 - 1.0) * 90.0),
        ];
        let [olon, olat] = origin_pair;
        let radius = rng.unit() * half;
        let want = pts
            .iter()
            .filter(|(lon, lat)| haversine_m(origin_pair, [*lon, *lat]) < radius)
            .count() as i64;
        let origin = format!("point({{longitude: {olon:.9}, latitude: {olat:.9}}})");
        let seek = format!(
            "MATCH (n:G) WHERE {} RETURN count(*) AS c",
            distance_seek(&origin, radius, "<")
        );
        assert_eq!(count(&mut c, &seek), want, "seek: {seek}");
        let scan = format!(
            "MATCH (n:G) WHERE {} RETURN count(*) AS c",
            distance_scan(&origin, radius, "<")
        );
        assert_eq!(count(&mut c, &scan), want, "scan control: {scan}");
    }
}

/// `point.withinBBox` answers null — so the row is filtered, never an error —
/// for a corner that is not a point (a map parameter) and for a stored value
/// that cannot be a point (a string, a missing property), with and without a
/// POINT index, and the same query still finds the real point when the
/// corners are points (live Neo4j 2026.05 answers null for every non-point
/// argument shape).
#[test]
fn bbox_over_non_point_operands_and_stored_values_is_empty_with_and_without_the_index() {
    let mut c = connection();
    run(
        &mut c,
        "CREATE (:Place {id: 'pt', loc: point({x: 1.0, y: 1.0})}), \
                (:Place {id: 'str', loc: 'abc'}), \
                (:Place {id: 'none'})",
    );
    let bbox = "MATCH (p:Place) WHERE point.withinBBox(p.loc, $lo, $hi) RETURN p.id AS id";
    let literal_bbox = "MATCH (p:Place) \
         WHERE point.withinBBox(p.loc, point({x: 0, y: 0}), point({x: 2, y: 2})) \
         RETURN p.id AS id";
    let non_point_corners = params(&[
        ("lo", map(&[("foo", Value::Int(42))])),
        ("hi", map(&[("bar", Value::Int(42))])),
    ]);

    for indexed in [false, true] {
        if indexed {
            run(&mut c, "CREATE POINT INDEX FOR (p:Place) ON (p.loc)");
        }
        let rows = c
            .query_with_params(bbox, non_point_corners.clone())
            .unwrap_or_else(|e| panic!("indexed={indexed}: {e}"));
        assert!(rows.rows.is_empty(), "indexed={indexed}: {:?}", rows.rows);

        let rows = run(&mut c, literal_bbox);
        assert_eq!(
            rows.rows,
            vec![vec![Value::String("pt".into())]],
            "indexed={indexed}: only the real point is inside the box"
        );
    }
}
