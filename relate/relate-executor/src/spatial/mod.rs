//! Point construction and geospatial predicates.
//!
//! Every `point()` argument rejection *inside a map* — value-domain
//! (unknown srid/crs, dimension mismatch, missing coordinate keys,
//! out-of-range latitude, non-finite coordinates, `crs`/`srid` conflict)
//! and type (a string where a coordinate belongs, a non-string `crs`, a
//! non-integer `srid`) alike — carries Neo4j's `ArgumentError` class via
//! [`Error::argument_error`]. The non-map argument itself is the one
//! exception: Neo4j's compile-time signature check reports it as
//! `SyntaxError`. Live-verified 2026-11-06 on
//! `neo4j:2026.09.0-enterprise` (Cypher 25) through the driver's error
//! code: every in-map shape → `Neo.ClientError.Statement.ArgumentError`
//! (GQLSTATUS 22N20/22N21/22N23 for values, 22N27 → 22G03 for types),
//! `point(5)` / `point('foo')` → `Neo.ClientError.Statement.SyntaxError`.
//! Each rejection site names its own [`ArgumentFault`], which the classifier
//! maps to the site's GQLSTATUS (22N20 dimension, 22N21 unknown srid/crs,
//! 22N23 latitude, 22N24 non-finite, 22G03 for the type rows); the sites
//! with no recorded live code (missing keys, `crs`/`srid` conflict,
//! geographic keys with a cartesian srid) keep the general code.
//! The converted `SpatialFunctionsAcceptanceTest` corpus asserts the same
//! classes. The `InvalidArgumentValue:` / `InvalidArgumentType:` detail
//! tokens are kept verbatim — only the class changes (the ADR-0489
//! vocabulary).

use relate_core::{point_from_map, Error, Family, Result, Srid, Value};

/// `point()` argument handling (ADR-0167, LABS-169). Nodes and relationships
/// are resolved to their property maps by the caller (`bi_point`), so what
/// reaches this function is maps, null, and any other runtime value: the
/// planner's `point` shape rule rejects a statically-known non-map argument
/// (a literal; `function_meta.rs`), and this `_` arm is the runtime
/// backstop for the shapes only execution can see (a non-map parameter, a
/// projected value). Live neo4j:2026.09 reports every non-map spelling —
/// literal or parameter — as the SyntaxError class this arm carries.
pub(crate) fn point_construct(vals: &[Value]) -> Result<Value> {
    match vals.first() {
        Some(Value::Map(map)) => point_from_map(map, None),
        Some(Value::Null) => Ok(Value::Null),
        // Live neo4j:2026.09 (Cypher 25) rejects a non-map `point()`
        // argument at compile time with `Neo.ClientError.Statement.
        // SyntaxError` ("Type mismatch: expected Map, Node or
        // Relationship but was <type>"); the class is the SyntaxError
        // family, unlike every in-map rejection below.
        _ => Err(Error::point_requires_a_map()),
    }
}

/// A Cartesian-2D point carrying a height: a stored point whose srid
/// contradicts its dimension, which `point.distance` raises on
/// (`InvalidPoint`). Only a verbatim-storing path can produce one.
pub(crate) fn is_malformed_cartesian_2d(srid: i32, z: Option<f64>) -> bool {
    srid == Srid::Cartesian2D.code() && z.is_some()
}

pub(crate) fn finite_cartesian_2d(p: &relate_core::PointValue) -> bool {
    p.srid == Srid::Cartesian2D.code() && p.z.is_none() && p.x.is_finite() && p.y.is_finite()
}

/// A point's two horizontal coordinates, `[x, y]` (longitude, latitude).
fn xy(p: &relate_core::PointValue) -> [f64; 2] {
    [p.x, p.y]
}

/// A point's three coordinates, `[x, y, height]`. A 2D point has no height
/// axis, so its projected height is 0 — the neutral value for both the
/// planar norm and the geodesic's orthogonal height leg. The group's
/// dimension is validated up front, so a group never mixes 2D and 3D points.
fn xyz(p: &relate_core::PointValue) -> [f64; 3] {
    match p.z {
        Some(height) => [p.x, p.y, height],
        None => [p.x, p.y, 0.0],
    }
}

/// Decode and validate a point group in one pass: `Ok(None)` when the points
/// name different CRSes (Neo4j compares coordinate reference systems
/// exactly, so the predicates answer null), else the one family they then
/// dispatch on. Two rules decide the family and the dimension:
///
/// - a srid inside `point()`'s four pins both the family and the dimension,
///   so every point's height must be present iff that srid is 3D;
/// - a srid outside that domain (reachable only through the load surface's
///   raw `SRID=`) decodes to no CRS and is treated as planar cartesian by
///   every predicate, with the points merely having to agree with each other
///   on the dimension.
///
/// `point()` maintains these invariants, but the load surface takes the srid
/// from `SRID=` and the coordinate arity from the `POINT Z` marker without
/// cross-checking, so a disagreement is reachable and is surfaced rather
/// than silently answered as planar or with an unconstrained height axis.
/// The group's srid is `first.srid`, since a CRS mismatch answers `None`.
fn decode_family(
    first: &relate_core::PointValue,
    rest: &[&relate_core::PointValue],
) -> Result<Option<Family>> {
    if rest.iter().any(|p| p.srid != first.srid) {
        return Ok(None);
    }
    let (family, has_height) = match Srid::from_code(first.srid) {
        Some(srid) => (srid.family(), srid.is_3d()),
        None => (Family::Cartesian, first.z.is_some()),
    };
    if std::iter::once(first)
        .chain(rest.iter().copied())
        .any(|p| p.z.is_some() != has_height)
    {
        return Err(inconsistent_dimension(first.srid));
    }
    Ok(Some(family))
}

/// The one wording for a stored point whose height contradicts its srid.
fn inconsistent_dimension(srid: i32) -> Error {
    Error::execution(format!(
        "InvalidPoint: srid {srid} does not match the coordinate dimension"
    ))
}

/// Neo4j's overflow-safe Euclidean norm (`CRSCalculator.pythagoras`):
/// scale every axis by the largest difference before squaring, so
/// coordinates near `f64::MAX` cannot overflow to Infinity. The axis count
/// is part of the signature, so mismatched widths cannot be passed.
///
/// A NaN axis difference stays sticky: `f64::max` ignores NaN where Java's
/// `Math.max` propagates it, so a NaN coordinate yields NaN distance rather
/// than a fabricated zero. Hoisted out of the fold so the fold stays a plain
/// per-axis maximum.
pub(crate) fn pythagoras<const N: usize>(a: &[f64; N], b: &[f64; N]) -> f64 {
    if a.iter().zip(b).any(|(x, y)| (x - y).is_nan()) {
        return f64::NAN;
    }
    let max = a
        .iter()
        .zip(b)
        .fold(0.0f64, |acc, (x, y)| acc.max((x - y).abs()));
    if max == 0.0 || !max.is_finite() {
        return max;
    }
    let scaled_sum: f64 = a.iter().zip(b).map(|(x, y)| ((x - y) / max).powi(2)).sum();
    max * scaled_sum.sqrt()
}

/// Neo4j's haversine earth radius in meters (LABS-256). The distance
/// seek's envelope geometry consumes the same constant — one fact, never
/// re-derived.
pub(crate) const EARTH_RADIUS_METERS: f64 = 6_378_140.0;

/// Great-circle central angle in radians over two `[longitude, latitude]`
/// pairs in degrees, ignoring any height. The operation order mirrors
/// Neo4j's `GeographicCalculator.distance` one for one — per-coordinate
/// `to_radians`, the coordinate differences in radians, `sin²(dlat/2) +
/// cos(lat1)·cos(lat2)·sin²(dlon/2)`, then `2·atan2(√α, √(1−α))` — which
/// is why the two answer bit-for-bit identically wherever the underlying
/// trig libraries agree. That order is load-bearing, not stylistic: a
/// near-antipodal pair turns a 1-ULP input difference into ~11 ULP of
/// the answer (the angle's sensitivity to `alpha` is `1/√(α·(1−α))`,
/// which blows up as `alpha` → 1), so an "equivalent" rearrangement of
/// this arithmetic moves the last digits of the answer. The spatial tests
/// pin both boundaries — the pair that is bit-exact against the
/// reference and the near-antipodal band where only the trig library's
/// ULP can differ.
fn great_circle(a: &[f64; 2], b: &[f64; 2]) -> f64 {
    let lon1 = a[0].to_radians();
    let lat1 = a[1].to_radians();
    let lon2 = b[0].to_radians();
    let lat2 = b[1].to_radians();
    let dlon = lon2 - lon1;
    let dlat = lat2 - lat1;
    let alpha = (dlat / 2.0).sin().powi(2) + lat1.cos() * lat2.cos() * (dlon / 2.0).sin().powi(2);
    2.0 * alpha.sqrt().atan2((1.0 - alpha).sqrt())
}

/// Geodesic distance over the ellipsoid-free sphere, with the height axis
/// treated as orthogonal to the surface distance (Neo4j's
/// `GeographicCalculator.distance`). The average height is halved before
/// adding so two extreme heights cannot overflow; the two legs combine
/// through [`pythagoras`], the scaled, NaN-propagating sum of squares the
/// Cartesian distance uses — not `f64::hypot`, whose libm symbol is
/// versioned `GLIBC_2.35` and alone raised the Linux artifacts' glibc floor
/// above 2.34 (Amazon Linux 2023, RHEL 9).
fn geographic_distance(a: &relate_core::PointValue, b: &relate_core::PointValue) -> f64 {
    let (a3, b3) = (xyz(a), xyz(b));
    let avg_height = a3[2] / 2.0 + b3[2] / 2.0;
    let surface = (EARTH_RADIUS_METERS + avg_height) * great_circle(&xy(a), &xy(b));
    pythagoras(&[surface, a3[2] - b3[2]], &[0.0, 0.0])
}

/// The one null policy of the point predicates: a null among the leading
/// `arity` arguments yields null.
fn has_null_argument(vals: &[Value], arity: usize) -> bool {
    vals.iter().take(arity).any(Value::is_null)
}

/// Distance between two points, or `None` when their CRSes differ (Neo4j
/// compares coordinate reference systems exactly: a dimensionality or
/// CRS-family mismatch is null, not a number). The one distance core: the
/// `point.distance` builtin and the `SpatialSeek::Distance` index seek over
/// its comparison form both ride it.
pub(crate) fn distance_between(
    a: &relate_core::PointValue,
    b: &relate_core::PointValue,
) -> Result<Option<f64>> {
    let Some(family) = decode_family(a, &[b])? else {
        return Ok(None);
    };
    let distance = match family {
        Family::Cartesian => pythagoras(&xyz(a), &xyz(b)),
        Family::Geographic => geographic_distance(a, b),
    };
    Ok(Some(distance))
}

/// `point.distance(a, b)`: the distance between two points of one CRS,
/// null when either argument is null, not a point, or of a different CRS
/// family; a wrong argument count is the one typed refusal. The
/// `point.withinBBox` entry point follows the same split; `point()` keeps
/// its typed errors for a malformed map.
pub(crate) fn point_distance(vals: &[Value]) -> Result<Value> {
    if has_null_argument(vals, 2) {
        return Ok(Value::Null);
    }
    // Matching the slice itself, so the count is part of the pattern: the
    // registry owns it (`ARITY_EXACTLY_TWO`), and this arm is the refusal a
    // future entry point meets for a wrong count, never a silent null.
    match vals {
        [Value::Point(a), Value::Point(b)] => match distance_between(a, b)? {
            Some(distance) => Ok(Value::Float(distance)),
            None => Ok(Value::Null),
        },
        // Two arguments that are not both points: not a fault. Live answers
        // null for it, exactly as it does for a null argument or a pair
        // whose coordinate-reference families disagree (live 2026.10.1:
        // `point.distance(point({x:0,y:0}), 5)`, `…, 'nope')`,
        // `…, {x:1,y:1})` and a cartesian/geographic pair all return null).
        [_, _] => Ok(Value::Null),
        _ => Err(Error::invalid_number_of_arguments(
            "point.distance() requires exactly two arguments",
        )),
    }
}

/// Inclusive per-axis containment: `min <= v <= max`.
fn within(v: f64, min: f64, max: f64) -> bool {
    min <= v && v <= max
}

/// The bbox longitude axis's wrap decision — the one owner of the
/// residual predicate's wrap arm and the seek envelope builder's split
/// (the proptest oracle holds the two against each other): an inverted
/// longitude wraps for the geographic family and admits nothing
/// otherwise.
pub(crate) fn bbox_longitude_wraps(srid: i32, lo_x: f64, hi_x: f64) -> bool {
    relate_model::point::is_geographic(srid) && lo_x > hi_x
}

/// Inclusive containment in the three-axis box `[x, y, height]`: `p` lies
/// between `lo` and `hi` on every axis. The longitude axis rides the one
/// wrap decision ([`bbox_longitude_wraps`]): a wrapping box covers the
/// ±180 band instead of the inverted range; a non-wrapping (or
/// non-geographic) box is the plain interval, which an inverted axis
/// empties. A 2D group's height axis is 0 on all three points, which
/// leaves it unconstrained.
fn bbox_contains(p: &[f64; 3], lo: &[f64; 3], hi: &[f64; 3], srid: i32) -> bool {
    let first = if bbox_longitude_wraps(srid, lo[0], hi[0]) {
        // Wrap: [lo[0], 180] ∪ [-180, hi[0]].
        p[0] >= lo[0] || p[0] <= hi[0]
    } else {
        within(p[0], lo[0], hi[0])
    };
    first && within(p[1], lo[1], hi[1]) && within(p[2], lo[2], hi[2])
}

/// `point.withinBBox(p, lowerLeft, upperRight)`: inclusive containment of
/// `p` in the box the two corner points span. Null when any argument is
/// null, when any argument is not a point (a string, a number, a list, a
/// map — live Neo4j answers null for every such shape, so a row whose
/// stored value cannot be a point simply fails the predicate), or when the
/// CRSes differ. A malformed point (a 3D srid with no height) is still an
/// `InvalidPoint` error, and a wrong argument count is the one typed
/// refusal, exactly as `point.distance` splits it.
pub(crate) fn point_within_bbox(vals: &[Value]) -> Result<Value> {
    // Matching the slice itself, so the count is part of the pattern: the
    // registry owns it, and the last arm is the refusal a future entry
    // point meets for a wrong count, never a silent null.
    match vals {
        [Value::Point(p), Value::Point(lo), Value::Point(hi)] => {
            match decode_family(p, &[lo, hi])? {
                None => Ok(Value::Null),
                // The family decode proves one CRS across the three
                // points; the wrap decision rides the same srid.
                Some(_) => Ok(Value::Bool(bbox_contains(
                    &xyz(p),
                    &xyz(lo),
                    &xyz(hi),
                    p.srid,
                ))),
            }
        }
        // Three arguments that are not all points — a null, a string, a
        // number, a list, a map: not a fault (live 2026.05 answers null).
        [_, _, _] => Ok(Value::Null),
        _ => Err(Error::invalid_number_of_arguments(
            "point.withinBBox() requires exactly three arguments",
        )),
    }
}

#[cfg(test)]
mod tests;
