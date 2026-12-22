use crate::vector::coords::VectorCoords;
use crate::vector::float16::{bf16_to_f64, f16_to_f64, f32_to_bf16_bits, f32_to_f16_bits};
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime};
use indexmap::IndexMap;
use std::fmt;

// The float-text vocabulary's own module (ADR-0743 item 5), re-exported
// once — the one public path the engine's text forms already name.
mod float_text;
pub use float_text::{
    float_text, java_double_text, non_finite_float_text_of, parse_non_finite_float_text,
    split_scientific,
};

/// ISO 8601 duration with separate month, day, second, and nanosecond components.
/// chrono::Duration does not support months/years, so we need a custom type.
#[derive(Debug, Clone, PartialEq)]
pub struct IsoDuration {
    pub months: i64,
    pub days: i64,
    pub seconds: i64,
    pub nanoseconds: i64,
}

impl IsoDuration {
    pub fn new(months: i64, days: i64, seconds: i64, nanoseconds: i64) -> Self {
        Self {
            months,
            days,
            seconds,
            nanoseconds,
        }
    }

    pub fn zero() -> Self {
        Self::new(0, 0, 0, 0)
    }
}

impl fmt::Display for IsoDuration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "P")?;
        let years = self.months / 12;
        let months = self.months % 12;
        if years != 0 {
            write!(f, "{years}Y")?;
        }
        if months != 0 {
            write!(f, "{months}M")?;
        }
        if self.days != 0 {
            write!(f, "{}D", self.days)?;
        }

        // Normalize seconds + nanoseconds: combine into total nanoseconds,
        // then split back out so signs are consistent.
        // Engine durations are i128-based (Temporal::Duration.nanos), and
        // seconds * 1e9 overflows i64 for extreme magnitudes (e.g.
        // duration({years: 1000000, ...}) scale values from Temporal10),
        // so the combined math is done in i128, which covers the full
        // range representable by the i64 fields.
        let total_nanos = i128::from(self.seconds) * 1_000_000_000 + i128::from(self.nanoseconds);
        let has_time = total_nanos != 0;

        if has_time || (self.months == 0 && self.days == 0) {
            write!(f, "T")?;

            let negative = total_nanos < 0;
            let abs_nanos = total_nanos.unsigned_abs();
            let abs_seconds = abs_nanos / 1_000_000_000;
            let frac_nanos = abs_nanos % 1_000_000_000;

            let hours = abs_seconds / 3600;
            let mins = (abs_seconds % 3600) / 60;
            let secs = abs_seconds % 60;

            let sign = if negative { "-" } else { "" };

            if hours != 0 {
                write!(f, "{sign}{hours}H")?;
            }
            if mins != 0 {
                // If hours were written with sign, don't repeat for mins
                // But Cypher format: each component can have its own sign
                write!(f, "{sign}{mins}M")?;
            }
            if secs != 0 || frac_nanos != 0 || (!has_time && self.months == 0 && self.days == 0) {
                if frac_nanos != 0 {
                    let frac = format!("{frac_nanos:09}");
                    let trimmed = frac.trim_end_matches('0');
                    write!(f, "{sign}{secs}.{trimmed}S")?;
                } else {
                    write!(f, "{sign}{secs}S")?;
                }
            }
        }
        Ok(())
    }
}

/// Cypher point value with SRID and 2D/3D coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct PointValue {
    pub srid: i32,
    pub x: f64,
    pub y: f64,
    pub z: Option<f64>,
}

impl PointValue {
    pub fn cartesian_2d(x: f64, y: f64) -> Self {
        Self {
            srid: 7203,
            x,
            y,
            z: None,
        }
    }

    pub fn cartesian_3d(x: f64, y: f64, z: f64) -> Self {
        Self {
            srid: 9157,
            x,
            y,
            z: Some(z),
        }
    }

    pub fn wgs84_2d(longitude: f64, latitude: f64) -> Self {
        Self {
            srid: 4326,
            x: longitude,
            y: latitude,
            z: None,
        }
    }

    pub fn wgs84_3d(longitude: f64, latitude: f64, height: f64) -> Self {
        Self {
            srid: 4979,
            x: longitude,
            y: latitude,
            z: Some(height),
        }
    }

    /// True for a point carrying a third coordinate. A point's dimensionality
    /// is part of its CRS (`4326`/`7203` are 2D, `4979`/`9157` are 3D).
    pub fn is_3d(&self) -> bool {
        self.z.is_some()
    }

    /// The Neo4j CRS name of this point's coordinate space — `wgs-84`,
    /// `wgs-84-3d`, `cartesian` or `cartesian-3d` — or `None` when the
    /// srid/dimensionality pair is outside the four `point()` codes (a
    /// decoder can produce such a value; `point()` cannot). The names come
    /// from [`crate::wire::crs_name`], the canonical mapping every surface
    /// shares. Describing surfaces read [`PointValue::frame`] (in
    /// `point.rs`), the CRS-or-srid decision built on this.
    pub fn crs_name(&self) -> Option<&'static str> {
        let canonical_3d = crate::point::srid_dimension(self.srid)? == 3;
        (canonical_3d == self.is_3d()).then(|| crate::wire::crs_name(self.srid))
    }
}

impl fmt::Display for PointValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.z {
            Some(z) => write!(
                f,
                "point({{srid: {}, x: {}, y: {}, z: {}}})",
                self.srid, self.x, self.y, z
            ),
            None => write!(
                f,
                "point({{srid: {}, x: {}, y: {}}})",
                self.srid, self.x, self.y
            ),
        }
    }
}

/// Why [`VectorCoordKind::coerce`] rejected a coordinate — the reason
/// vocabulary the boundary that renders it maps to its typed error
/// (ADR-0706); the model owns no user-facing sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoordError {
    /// Not finite (a NaN is only tolerated for the integer kinds, where
    /// it coerces to zero, matching live Neo4j).
    NonFinite,
    /// Truncated value outside the kind's integer width.
    Overflow,
    /// The float does not survive the kind's precision.
    Inexact,
}

/// A vector coordinate type (CIP-216/CIP-200): the numeric types valid
/// inside `VECTOR<...>`/`VECTOR(...)`. `Int64`/`Float64` double as ordinary
/// plain property types (aliases for `INTEGER`/`FLOAT`) outside a vector
/// type; the others (`Float16`, `BFloat16`, `Float32`, `Int8`/`Int16`/
/// `Int32`) are valid only as a vector coordinate type. Lives in
/// `relate-model` (rather than the parser, where it originated) so the
/// runtime `CypherValue::Vector` variant can carry it without a circular
/// crate dependency -- the parser re-exports this same type as
/// `relate_parser::VectorCoordKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VectorCoordKind {
    Int8,
    Int16,
    Int32,
    Int64,
    /// IEEE-754 binary16: 10 mantissa bits, range ±65504.
    Float16,
    /// bfloat16: the top 16 bits of an IEEE-754 binary32 (8 exponent bits,
    /// 7 mantissa bits), so its range matches FLOAT32's at lower precision.
    BFloat16,
    Float32,
    Float64,
}

/// The one spelling of the two-token `SIGNED INTEGER` alias — the key
/// [`VectorCoordKind::from_alias`] matches. A reader that lexes the pair as
/// two tokens joins it to this constant, so the spelling cannot drift from
/// the alias table.
pub const SIGNED_INTEGER_ALIAS: &str = "SIGNED INTEGER";

impl VectorCoordKind {
    /// Whether this coordinate kind stores its elements as `CypherValue::Int`
    /// (the four integer-family kinds) vs `CypherValue::Float` (the two
    /// floating-point kinds).
    pub fn is_integer(&self) -> bool {
        !matches!(
            self,
            VectorCoordKind::Float16
                | VectorCoordKind::BFloat16
                | VectorCoordKind::Float32
                | VectorCoordKind::Float64
        )
    }

    /// The CIP-200 "Ordering of the Vector Type" coordinate-type rank:
    /// INTEGER8 < INTEGER16 < INTEGER32 < INTEGER64 < BFLOAT16 < FLOAT16 <
    /// FLOAT32 < FLOAT64 (Neo4j's `CypherTypeOrder`: BFLOAT16 precedes
    /// FLOAT16).
    pub fn order_rank(&self) -> u8 {
        match self {
            VectorCoordKind::Int8 => 0,
            VectorCoordKind::Int16 => 1,
            VectorCoordKind::Int32 => 2,
            VectorCoordKind::Int64 => 3,
            VectorCoordKind::BFloat16 => 4,
            VectorCoordKind::Float16 => 5,
            VectorCoordKind::Float32 => 6,
            VectorCoordKind::Float64 => 7,
        }
    }

    /// Narrows a finite `f64` to this kind's floating precision
    /// (round-to-nearest-even) and returns it widened again — the one
    /// conversion shared by `vector()` construction, the JSON exactness
    /// check and JSON decoding. `None` when the input is not finite or the
    /// narrowing overflows the kind's range. Integer kinds always return
    /// `None`: their coordinates are integers, converted by their own path.
    pub fn narrow_float(self, f: f64) -> Option<f64> {
        if !f.is_finite() {
            return None;
        }
        let narrowed = match self {
            VectorCoordKind::Float64 => f,
            VectorCoordKind::Float32 => f as f32 as f64,
            VectorCoordKind::Float16 => f16_to_f64(f32_to_f16_bits(f as f32)),
            VectorCoordKind::BFloat16 => bf16_to_f64(f32_to_bf16_bits(f as f32)),
            VectorCoordKind::Int8
            | VectorCoordKind::Int16
            | VectorCoordKind::Int32
            | VectorCoordKind::Int64 => return None,
        };
        narrowed.is_finite().then_some(narrowed)
    }

    /// Whether `f` survives this kind's narrowing unchanged: the one
    /// exactness rule a stored coordinate must satisfy — it spells exactly
    /// the value the kind holds, not a rounded one. [`Self::narrow_float`]
    /// is the conversion behind it, so the JSON codec and every surface's
    /// "can this value be written as this coordinate type" guard share one
    /// predicate; `float32_exact` is this rule's FLOAT32 case. Always
    /// `false` for the integer kinds: their coordinates are integers,
    /// converted by their own path.
    pub fn is_exact(self, f: f64) -> bool {
        f.is_finite() && self.narrow_float(f) == Some(f)
    }

    /// Coerce one `vector()` coordinate to this kind's `Coord` — the one
    /// spelling of the kind→family mapping and the per-kind value rules
    /// (integer truncation/width, float narrowing/finiteness), beside
    /// `holds_int`/`narrow_float`. `Err` carries the caller-facing
    /// reason; the executor maps it to its typed errors.
    pub fn coerce(self, n: f64) -> Result<crate::Coord, CoordError> {
        if self.is_integer() {
            let n = if n.is_nan() { 0.0 } else { n };
            if !n.is_finite() {
                return Err(CoordError::NonFinite);
            }
            let truncated = n.trunc();
            let in_cast_range = truncated >= i64::MIN as f64 && truncated <= i64::MAX as f64;
            let value = truncated as i64;
            if !(in_cast_range && self.holds_int(value)) {
                return Err(CoordError::Overflow);
            }
            Ok(crate::Coord::I(value))
        } else {
            if !n.is_finite() {
                return Err(CoordError::NonFinite);
            }
            self.narrow_float(n)
                .map(crate::Coord::F)
                .ok_or(CoordError::Inexact)
        }
    }

    /// Whether this kind is stored as a 2-byte family (FLOAT16, BFLOAT16;
    /// ADR-0736) — the one predicate for the half-width kind pair, beside
    /// [`Self::is_integer`].
    pub fn is_half_width(self) -> bool {
        matches!(self, VectorCoordKind::Float16 | VectorCoordKind::BFloat16)
    }

    /// Whether the integer `n` is a coordinate this kind holds — within
    /// the kind's two's-complement width: the integer half of
    /// [`Self::is_exact`], the one width predicate the JSON codec and every
    /// surface's integer-coordinate guard share. Always `false` for the
    /// floating kinds: their coordinates are floats.
    pub fn holds_int(self, n: i64) -> bool {
        match self {
            VectorCoordKind::Int8 => i8::try_from(n).is_ok(),
            VectorCoordKind::Int16 => i16::try_from(n).is_ok(),
            VectorCoordKind::Int32 => i32::try_from(n).is_ok(),
            VectorCoordKind::Int64 => true,
            VectorCoordKind::Float16
            | VectorCoordKind::BFloat16
            | VectorCoordKind::Float32
            | VectorCoordKind::Float64 => false,
        }
    }
}

/// Coordinate for geometry types (2D).
pub type Coord2D = [f64; 2];

/// Extended geometry types beyond Point.
#[derive(Debug, Clone, PartialEq)]
pub enum GeometryValue {
    LineString {
        coordinates: Vec<Coord2D>,
        srid: i32,
    },
    Polygon {
        /// Outer ring first, then holes.
        rings: Vec<Vec<Coord2D>>,
        srid: i32,
    },
    MultiPoint {
        points: Vec<Coord2D>,
        srid: i32,
    },
    MultiLineString {
        lines: Vec<Vec<Coord2D>>,
        srid: i32,
    },
    MultiPolygon {
        polygons: Vec<Vec<Vec<Coord2D>>>,
        srid: i32,
    },
    GeometryCollection {
        geometries: Vec<GeometryValue>,
        srid: i32,
    },
}

impl GeometryValue {
    /// Return the SRID of this geometry.
    pub fn srid(&self) -> i32 {
        match self {
            GeometryValue::LineString { srid, .. }
            | GeometryValue::Polygon { srid, .. }
            | GeometryValue::MultiPoint { srid, .. }
            | GeometryValue::MultiLineString { srid, .. }
            | GeometryValue::MultiPolygon { srid, .. }
            | GeometryValue::GeometryCollection { srid, .. } => *srid,
        }
    }

    /// Return the geometry type name (matching WKT type names).
    pub fn type_name(&self) -> &'static str {
        match self {
            GeometryValue::LineString { .. } => "LineString",
            GeometryValue::Polygon { .. } => "Polygon",
            GeometryValue::MultiPoint { .. } => "MultiPoint",
            GeometryValue::MultiLineString { .. } => "MultiLineString",
            GeometryValue::MultiPolygon { .. } => "MultiPolygon",
            GeometryValue::GeometryCollection { .. } => "GeometryCollection",
        }
    }
}

impl fmt::Display for GeometryValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GeometryValue::LineString { coordinates, srid } => {
                write!(f, "linestring({{srid: {srid}, coordinates: [")?;
                for (i, c) in coordinates.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "[{}, {}]", c[0], c[1])?;
                }
                write!(f, "]}})")
            }
            GeometryValue::Polygon { rings, srid } => {
                write!(f, "polygon({{srid: {srid}, coordinates: [")?;
                for (i, ring) in rings.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "[")?;
                    for (j, c) in ring.iter().enumerate() {
                        if j > 0 {
                            write!(f, ", ")?;
                        }
                        write!(f, "[{}, {}]", c[0], c[1])?;
                    }
                    write!(f, "]")?;
                }
                write!(f, "]}})")
            }
            GeometryValue::MultiPoint { points, srid } => {
                write!(f, "multipoint({{srid: {srid}, coordinates: [")?;
                for (i, c) in points.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "[{}, {}]", c[0], c[1])?;
                }
                write!(f, "]}})")
            }
            GeometryValue::MultiLineString { lines: _, srid } => {
                write!(f, "multilinestring({{srid: {srid}, ...}})")
            }
            GeometryValue::MultiPolygon { polygons: _, srid } => {
                write!(f, "multipolygon({{srid: {srid}, ...}})")
            }
            GeometryValue::GeometryCollection { geometries, srid } => {
                write!(
                    f,
                    "geometrycollection({{srid: {}, count: {}}})",
                    srid,
                    geometries.len()
                )
            }
        }
    }
}

/// The core value type for Relate.
///
/// Every value flowing through the query engine is represented as a `CypherValue`.
/// This replaces Go's `interface{}` with a proper algebraic type.
#[derive(Debug, Clone)]
pub enum CypherValue {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    /// The UUID kind (ADR-0747): the engine's `Value::Uuid` crosses here
    /// losslessly, renders as its canonical lowercase hyphenated string,
    /// and classifies the column type `UUID`. Equality-only in Cypher —
    /// `PartialOrd` never orders two UUIDs.
    Uuid(u128),
    /// A byte array (ADR-0915): the engine's `Value::Bytes` crosses here
    /// losslessly, replacing the ADR-0327 list-of-integers crossing. The
    /// wire JSON renders it as standard padded base64 under the `BINARY`
    /// column type; Bolt carries it as PackStream Bytes.
    Bytes(std::sync::Arc<[u8]>),
    List(Vec<CypherValue>),
    Map(IndexMap<String, CypherValue>),
    Node {
        id: i64,
        labels: Vec<String>,
        properties: IndexMap<String, CypherValue>,
    },
    Relationship {
        id: i64,
        start_id: i64,
        end_id: i64,
        rel_type: String,
        properties: IndexMap<String, CypherValue>,
    },
    Path {
        nodes: Vec<CypherValue>,
        relationships: Vec<CypherValue>,
    },
    Date(NaiveDate),
    Time(NaiveTime, Option<FixedOffset>),
    /// DateTime with fixed offset and optional IANA timezone name (e.g., "Europe/Stockholm").
    DateTime(DateTime<FixedOffset>, Option<String>),
    LocalDateTime(NaiveDateTime),
    Duration(IsoDuration),
    Point(PointValue),
    Geometry(GeometryValue),
    /// CIP-200 VECTOR runtime value: a fixed-length, homogeneously-typed
    /// numeric vector distinct from `List`, its coordinates packed per
    /// family (ADR-0706). Homogeneous and kind-exact by construction —
    /// the canonical [`CypherValue::vector`] constructor is the only way
    /// to produce one. The dimension is `coords.len()` — carried by the
    /// family buffer, never a second field that could desync.
    Vector {
        coord: VectorCoordKind,
        coords: VectorCoords,
    },
}

impl CypherValue {
    /// Returns true if this value is Null.
    pub fn is_null(&self) -> bool {
        matches!(self, CypherValue::Null)
    }

    /// The one way a `Vector` is built (ADR-0706): `dim` is
    /// `coords.len()`, and no site constructs the variant by hand, so the
    /// packed form cannot desync from `coord` or `dim`. The constructor
    /// owns the whole exactness invariant
    /// ([`VectorCoords::assert_conforms`]) — family/kind pairing and
    /// every coordinate's width and precision — so no consumer downstream
    /// re-validates (the encode-side checks this replaces lived in
    /// `serde_value`). User-input rejection stays typed at the coercion
    /// boundaries (`vector()`'s Overflow/TypeError, the serde decoder's
    /// fail-closed paths); this assert fires only on an engine bug that
    /// bypasses them.
    pub fn vector(coord: VectorCoordKind, coords: VectorCoords) -> CypherValue {
        coords.assert_conforms(coord);
        CypherValue::Vector { coord, coords }
    }

    /// True for the five temporal variants (`Date`, `Time`, `DateTime`,
    /// `LocalDateTime`, `Duration`) — the one enumeration of the set, beside
    /// [`Self::is_null`] and `type_name`; the renderers that classify
    /// temporals (TOON's scalars-bare token policy) consult this instead of
    /// re-listing the variants, and a new variant is a compile error here.
    pub fn is_temporal(&self) -> bool {
        match self {
            CypherValue::Date(_)
            | CypherValue::Time(..)
            | CypherValue::DateTime(..)
            | CypherValue::LocalDateTime(_)
            | CypherValue::Duration(_) => true,
            CypherValue::Null
            | CypherValue::Bool(_)
            | CypherValue::Int(_)
            | CypherValue::Float(_)
            | CypherValue::Str(_)
            | CypherValue::Uuid(_)
            | CypherValue::Bytes(_)
            | CypherValue::List(_)
            | CypherValue::Map(_)
            | CypherValue::Node { .. }
            | CypherValue::Relationship { .. }
            | CypherValue::Path { .. }
            | CypherValue::Geometry(_)
            | CypherValue::Vector { .. }
            | CypherValue::Point(_) => false,
        }
    }

    /// The constructor word a wire scalar's Cypher literal round-trips
    /// through (`date('…')`, `duration('…')`, `uuid('…')`) — the ONE
    /// table of the bare-Display set: every member names its constructor
    /// here and nothing else enumerates the set. `None` = not a wire
    /// scalar.
    pub fn wire_constructor(&self) -> Option<&'static str> {
        match self {
            CypherValue::Date(_) => Some("date"),
            CypherValue::Time(..) => Some("time"),
            CypherValue::DateTime(..) => Some("datetime"),
            CypherValue::LocalDateTime(_) => Some("localdatetime"),
            CypherValue::Duration(_) => Some("duration"),
            CypherValue::Uuid(_) => Some("uuid"),
            // Every non-member spelled: a future variant is a compile
            // error at this one table, never a silent None.
            CypherValue::Null
            | CypherValue::Bool(_)
            | CypherValue::Int(_)
            | CypherValue::Float(_)
            | CypherValue::Str(_)
            | CypherValue::Bytes(_)
            | CypherValue::List(_)
            | CypherValue::Map(_)
            | CypherValue::Node { .. }
            | CypherValue::Relationship { .. }
            | CypherValue::Path { .. }
            | CypherValue::Geometry(_)
            | CypherValue::Vector { .. }
            | CypherValue::Point(_) => None,
        }
    }

    /// True for the scalars whose `Display` is their wire form — the
    /// temporals (their ISO-8601 spellings) and a UUID (its canonical
    /// hyphenated text, ADR-0747): derived from
    /// [`Self::wire_constructor`], the one table, so a renderer never
    /// re-lists the variants and a new bare-Display scalar is declared
    /// exactly once. [`Self::is_temporal`] is the subset.
    pub fn is_wire_scalar(&self) -> bool {
        self.wire_constructor().is_some()
    }

    /// Returns the type name as a string (for the `type()` function).
    pub fn type_name(&self) -> &'static str {
        match self {
            CypherValue::Null => "NULL",
            CypherValue::Bool(_) => "BOOLEAN",
            CypherValue::Int(_) => "INTEGER",
            CypherValue::Float(_) => "FLOAT",
            CypherValue::Str(_) => "STRING",
            CypherValue::Uuid(_) => "UUID",
            CypherValue::Bytes(_) => "BINARY",
            CypherValue::List(_) => "LIST",
            CypherValue::Map(_) => "MAP",
            CypherValue::Node { .. } => "NODE",
            CypherValue::Relationship { .. } => "RELATIONSHIP",
            CypherValue::Path { .. } => "PATH",
            CypherValue::Date(_) => "DATE",
            CypherValue::Time(_, _) => "TIME",
            CypherValue::DateTime(..) => "DATE_TIME",
            CypherValue::LocalDateTime(_) => "LOCAL_DATE_TIME",
            CypherValue::Duration(_) => "DURATION",
            CypherValue::Point(_) => "POINT",
            CypherValue::Geometry(g) => g.type_name(),
            CypherValue::Vector { .. } => "VECTOR",
        }
    }

    /// Attempts to extract a boolean value.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            CypherValue::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// Attempts to extract an integer value.
    pub fn as_int(&self) -> Option<i64> {
        match self {
            CypherValue::Int(i) => Some(*i),
            _ => None,
        }
    }

    /// Attempts to extract a float value, including int-to-float promotion.
    pub fn as_float(&self) -> Option<f64> {
        match self {
            CypherValue::Float(f) => Some(*f),
            CypherValue::Int(i) => Some(*i as f64),
            _ => None,
        }
    }

    /// Attempts to extract a string reference.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            CypherValue::Str(s) => Some(s),
            _ => None,
        }
    }

    /// Attempts to extract a list reference.
    pub fn as_list(&self) -> Option<&[CypherValue]> {
        match self {
            CypherValue::List(l) => Some(l),
            _ => None,
        }
    }

    /// Attempts to extract a map reference.
    pub fn as_map(&self) -> Option<&IndexMap<String, CypherValue>> {
        match self {
            CypherValue::Map(m) => Some(m),
            _ => None,
        }
    }

    /// Returns true if this value is truthy in Cypher's three-valued logic.
    /// Null returns None (unknown), true/false return Some(bool).
    pub fn to_bool_3vl(&self) -> Option<bool> {
        match self {
            CypherValue::Null => None,
            CypherValue::Bool(b) => Some(*b),
            _ => Some(true), // Non-null, non-bool values are truthy
        }
    }

    /// Coerce to a numeric type for arithmetic.
    /// Returns (value_as_f64, is_integer).
    pub fn as_numeric(&self) -> Option<(f64, bool)> {
        match self {
            CypherValue::Int(i) => Some((*i as f64, true)),
            CypherValue::Float(f) => Some((*f, false)),
            _ => None,
        }
    }
}

impl fmt::Display for CypherValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CypherValue::Null => write!(f, "null"),
            CypherValue::Bool(b) => write!(f, "{b}"),
            CypherValue::Int(i) => write!(f, "{i}"),
            CypherValue::Float(v) => f.write_str(&float_text(*v)),
            CypherValue::Str(s) => write!(f, "\"{s}\""),
            // The canonical hyphenated text, bare — the same spelling the
            // engine's display form gives a UUID (ADR-0747); a UUID is not
            // a quoted string.
            CypherValue::Uuid(u) => write!(f, "{}", crate::uuid::uuid_hyphenated(*u)),
            // The wire text (ADR-0915): standard padded base64, bare.
            CypherValue::Bytes(b) => f.write_str(&crate::bytes_to_base64(b)),
            CypherValue::List(items) => {
                write!(f, "[")?;
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{item}")?;
                }
                write!(f, "]")
            }
            CypherValue::Map(map) => {
                write!(f, "{{")?;
                for (i, (k, v)) in map.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{k}: {v}")?;
                }
                write!(f, "}}")
            }
            CypherValue::Node {
                labels, properties, ..
            } => {
                write!(f, "(:{}", labels.join(":"))?;
                if !properties.is_empty() {
                    write!(f, " {{")?;
                    for (i, (k, v)) in properties.iter().enumerate() {
                        if i > 0 {
                            write!(f, ", ")?;
                        }
                        write!(f, "{k}: {v}")?;
                    }
                    write!(f, "}}")?;
                }
                write!(f, ")")
            }
            CypherValue::Relationship {
                rel_type,
                properties,
                ..
            } => {
                write!(f, "[:{rel_type}")?;
                if !properties.is_empty() {
                    write!(f, " {{")?;
                    for (i, (k, v)) in properties.iter().enumerate() {
                        if i > 0 {
                            write!(f, ", ")?;
                        }
                        write!(f, "{k}: {v}")?;
                    }
                    write!(f, "}}")?;
                }
                write!(f, "]")
            }
            CypherValue::Path {
                nodes,
                relationships,
            } => {
                for (i, node) in nodes.iter().enumerate() {
                    if i > 0 {
                        if let Some(rel) = relationships.get(i - 1) {
                            write!(f, "-{rel}-")?;
                        } else {
                            write!(f, "--")?;
                        }
                    }
                    write!(f, "{node}")?;
                }
                Ok(())
            }
            CypherValue::Date(d) => write!(f, "{d}"),
            CypherValue::Time(t, tz) => {
                use chrono::Timelike;
                // Format the time part with trimmed fractional seconds
                let nanos = t.nanosecond() % 1_000_000_000;
                if nanos != 0 {
                    let frac = format!("{nanos:09}");
                    let trimmed = frac.trim_end_matches('0');
                    write!(
                        f,
                        "{:02}:{:02}:{:02}.{}",
                        t.hour(),
                        t.minute(),
                        t.second(),
                        trimmed
                    )?;
                } else if t.second() != 0 {
                    write!(f, "{}", t.format("%H:%M:%S"))?;
                } else {
                    write!(f, "{}", t.format("%H:%M"))?;
                }
                // Format the timezone part
                if let Some(offset) = tz {
                    let total_secs = offset.local_minus_utc();
                    if total_secs == 0 {
                        write!(f, "Z")
                    } else {
                        let sign = if total_secs >= 0 { '+' } else { '-' };
                        let abs_secs = total_secs.unsigned_abs();
                        let hours = abs_secs / 3600;
                        let mins = (abs_secs % 3600) / 60;
                        let secs = abs_secs % 60;
                        if secs != 0 {
                            write!(f, "{sign}{hours:02}:{mins:02}:{secs:02}")
                        } else {
                            write!(f, "{sign}{hours:02}:{mins:02}")
                        }
                    }
                } else {
                    Ok(())
                }
            }
            CypherValue::DateTime(dt, tz_name) => {
                // Use ISO 8601 format with 'T' separator, trimmed nanos, and compact timezone
                let nanos = dt.timestamp_subsec_nanos();
                let date_part = dt.date_naive();
                let time_part = dt.time();
                if nanos != 0 {
                    let frac = format!("{nanos:09}");
                    let trimmed = frac.trim_end_matches('0');
                    write!(
                        f,
                        "{}T{}.{}",
                        date_part,
                        time_part.format("%H:%M:%S"),
                        trimmed
                    )?;
                } else {
                    write!(f, "{}T{}", date_part, time_part.format("%H:%M:%S"))?;
                }
                // Timezone offset
                let offset = dt.offset();
                let total_secs = offset.local_minus_utc();
                if total_secs == 0 {
                    write!(f, "Z")?;
                } else {
                    let sign = if total_secs >= 0 { '+' } else { '-' };
                    let abs_secs = total_secs.unsigned_abs();
                    let hours = abs_secs / 3600;
                    let mins = (abs_secs % 3600) / 60;
                    let secs_rem = abs_secs % 60;
                    if secs_rem != 0 {
                        write!(f, "{sign}{hours:02}:{mins:02}:{secs_rem:02}")?;
                    } else {
                        write!(f, "{sign}{hours:02}:{mins:02}")?;
                    }
                }
                // Append IANA timezone name if present
                if let Some(tz) = tz_name {
                    write!(f, "[{tz}]")?;
                }
                Ok(())
            }
            CypherValue::LocalDateTime(dt) => {
                // Use ISO 8601 format with 'T' separator and trimmed trailing zeros
                let nanos = dt.and_utc().timestamp_subsec_nanos();
                if nanos != 0 {
                    let frac = format!("{nanos:09}");
                    let trimmed = frac.trim_end_matches('0');
                    write!(
                        f,
                        "{}T{}.{}",
                        dt.date(),
                        dt.time().format("%H:%M:%S"),
                        trimmed
                    )
                } else {
                    write!(f, "{}T{}", dt.date(), dt.time().format("%H:%M:%S"))
                }
            }
            CypherValue::Duration(d) => write!(f, "{d}"),
            CypherValue::Point(p) => write!(f, "{p}"),
            CypherValue::Geometry(g) => write!(f, "{g}"),
            CypherValue::Vector { coord, coords } => coords.fmt_display(f, *coord),
        }
    }
}

impl PartialEq for CypherValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (CypherValue::Null, CypherValue::Null) => true,
            (CypherValue::Bool(a), CypherValue::Bool(b)) => a == b,
            (CypherValue::Int(a), CypherValue::Int(b)) => a == b,
            (CypherValue::Float(a), CypherValue::Float(b)) => a == b,
            // Exact Int-vs-Float equality: a plain `(a as f64) == b` cast
            // rounds away low bits for `|a| > 2^53`, which made `=` (and every
            // scan/residual/MERGE path built on it) disagree with exact
            // numeric equivalence keys -- so an index's presence could
            // silently change a MATCH/MERGE result. See
            // `canonical_key::eq_i64_f64`.
            (CypherValue::Int(a), CypherValue::Float(b)) => {
                crate::canonical_key::eq_i64_f64(*a, *b)
            }
            (CypherValue::Float(a), CypherValue::Int(b)) => {
                crate::canonical_key::eq_i64_f64(*b, *a)
            }
            (CypherValue::Str(a), CypherValue::Str(b)) => a == b,
            (CypherValue::Uuid(a), CypherValue::Uuid(b)) => a == b,
            (CypherValue::Bytes(a), CypherValue::Bytes(b)) => a == b,
            (CypherValue::List(a), CypherValue::List(b)) => a == b,
            (CypherValue::Map(a), CypherValue::Map(b)) => a == b,
            (CypherValue::Node { id: a, .. }, CypherValue::Node { id: b, .. }) => a == b,
            (CypherValue::Relationship { id: a, .. }, CypherValue::Relationship { id: b, .. }) => {
                a == b
            }
            (CypherValue::Date(a), CypherValue::Date(b)) => a == b,
            (CypherValue::Time(a, ao), CypherValue::Time(b, bo)) => a == b && ao == bo,
            (CypherValue::DateTime(a, _), CypherValue::DateTime(b, _)) => a == b,
            (CypherValue::LocalDateTime(a), CypherValue::LocalDateTime(b)) => a == b,
            (CypherValue::Duration(a), CypherValue::Duration(b)) => a == b,
            (CypherValue::Point(a), CypherValue::Point(b)) => a == b,
            (CypherValue::Geometry(a), CypherValue::Geometry(b)) => a == b,
            (
                CypherValue::Vector {
                    coord: ca,
                    coords: va,
                },
                CypherValue::Vector {
                    coord: cb,
                    coords: vb,
                },
            ) => {
                // The one vector-equality policy (ADR-0706): same kind,
                // elementwise-exact numeric coordinates — the same rule
                // the scalar arms apply and the core value's
                // `eq_non_null` shares, so `vector([1], … FLOAT)` equals
                // its integer spelling on both value types.
                ca == cb && va.numeric_eq(vb)
            }
            (
                CypherValue::Path {
                    nodes: n1,
                    relationships: r1,
                },
                CypherValue::Path {
                    nodes: n2,
                    relationships: r2,
                },
            ) => n1 == n2 && r1 == r2,
            _ => false,
        }
    }
}

impl PartialOrd for CypherValue {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        match (self, other) {
            (CypherValue::Int(a), CypherValue::Int(b)) => a.partial_cmp(b),
            (CypherValue::Float(a), CypherValue::Float(b)) => a.partial_cmp(b),
            // Exact Int-vs-Float ordering, kept consistent with the equality
            // above (both route through the same `canonical_key` domain), so
            // `<`/`ORDER BY` and `=` never disagree past `2^53`.
            (CypherValue::Int(a), CypherValue::Float(b)) => {
                crate::canonical_key::cmp_i64_f64(*a, *b)
            }
            (CypherValue::Float(a), CypherValue::Int(b)) => {
                crate::canonical_key::cmp_i64_f64(*b, *a).map(std::cmp::Ordering::reverse)
            }
            (CypherValue::Str(a), CypherValue::Str(b)) => a.partial_cmp(b),
            (CypherValue::Bool(a), CypherValue::Bool(b)) => a.partial_cmp(b),
            (CypherValue::Date(a), CypherValue::Date(b)) => a.partial_cmp(b),
            (CypherValue::List(a), CypherValue::List(b)) => {
                // Lexicographic comparison of lists
                for (av, bv) in a.iter().zip(b.iter()) {
                    match av.partial_cmp(bv) {
                        Some(std::cmp::Ordering::Equal) => continue,
                        Some(ord) => return Some(ord),
                        None => return None,
                    }
                }
                a.len().partial_cmp(&b.len())
            }
            (CypherValue::Time(a, ao), CypherValue::Time(b, bo)) => {
                // Sort times by UTC-normalized value
                match (ao, bo) {
                    (Some(a_off), Some(b_off)) => {
                        use chrono::Timelike;
                        let a_utc_secs =
                            a.num_seconds_from_midnight() as i64 - a_off.local_minus_utc() as i64;
                        let b_utc_secs =
                            b.num_seconds_from_midnight() as i64 - b_off.local_minus_utc() as i64;
                        match a_utc_secs.partial_cmp(&b_utc_secs) {
                            Some(std::cmp::Ordering::Equal) => {
                                // Compare nanoseconds within the second
                                let a_nanos = a.nanosecond() % 1_000_000_000;
                                let b_nanos = b.nanosecond() % 1_000_000_000;
                                a_nanos.partial_cmp(&b_nanos)
                            }
                            other => other,
                        }
                    }
                    (None, None) => a.partial_cmp(b),
                    _ => None,
                }
            }
            (CypherValue::DateTime(a, _), CypherValue::DateTime(b, _)) => a.partial_cmp(b),
            (CypherValue::LocalDateTime(a), CypherValue::LocalDateTime(b)) => a.partial_cmp(b),
            _ => None,
        }
    }
}

impl From<bool> for CypherValue {
    fn from(b: bool) -> Self {
        CypherValue::Bool(b)
    }
}

impl From<i64> for CypherValue {
    fn from(i: i64) -> Self {
        CypherValue::Int(i)
    }
}

impl From<f64> for CypherValue {
    fn from(f: f64) -> Self {
        CypherValue::Float(f)
    }
}

impl From<String> for CypherValue {
    fn from(s: String) -> Self {
        CypherValue::Str(s)
    }
}

impl From<&str> for CypherValue {
    fn from(s: &str) -> Self {
        CypherValue::Str(s.to_string())
    }
}

impl<T: Into<CypherValue>> From<Vec<T>> for CypherValue {
    fn from(v: Vec<T>) -> Self {
        CypherValue::List(v.into_iter().map(|x| x.into()).collect())
    }
}

impl<T: Into<CypherValue>> From<Option<T>> for CypherValue {
    fn from(o: Option<T>) -> Self {
        match o {
            Some(v) => v.into(),
            None => CypherValue::Null,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::approx_constant)]
    fn test_type_names() {
        assert_eq!(CypherValue::Null.type_name(), "NULL");
        assert_eq!(CypherValue::Bool(true).type_name(), "BOOLEAN");
        assert_eq!(CypherValue::Int(42).type_name(), "INTEGER");
        assert_eq!(CypherValue::Float(3.14).type_name(), "FLOAT");
        assert_eq!(CypherValue::Str("hello".into()).type_name(), "STRING");
        assert_eq!(CypherValue::List(vec![]).type_name(), "LIST");
        assert_eq!(CypherValue::Map(IndexMap::new()).type_name(), "MAP");
    }

    #[test]
    fn point_crs_name_classifies_the_four_point_codes() {
        let cases = [
            (PointValue::cartesian_2d(1.0, 2.0), "cartesian", false),
            (
                PointValue::cartesian_3d(1.0, 2.0, 3.0),
                "cartesian-3d",
                true,
            ),
            (PointValue::wgs84_2d(1.0, 2.0), "wgs-84", false),
            (PointValue::wgs84_3d(1.0, 2.0, 3.0), "wgs-84-3d", true),
        ];
        for (point, name, is_3d) in cases {
            assert_eq!(point.crs_name(), Some(name), "{point:?}");
            assert_eq!(point.is_3d(), is_3d, "{point:?}");
        }
        // A srid/dimensionality pair outside the four point() codes (only a
        // decoder can build one) has no CRS name.
        let unknown = PointValue {
            srid: 1234,
            x: 1.0,
            y: 2.0,
            z: None,
        };
        assert_eq!(unknown.crs_name(), None);
        let wrong_dimension = PointValue {
            srid: 7203,
            x: 1.0,
            y: 2.0,
            z: Some(3.0),
        };
        assert_eq!(wrong_dimension.crs_name(), None);
    }

    #[test]
    fn test_int_float_equality() {
        assert_eq!(CypherValue::Int(1), CypherValue::Float(1.0));
        assert_eq!(CypherValue::Float(1.0), CypherValue::Int(1));
        assert_ne!(CypherValue::Int(1), CypherValue::Float(1.5));
    }

    #[test]
    fn test_partial_ord() {
        assert!(CypherValue::Int(1) < CypherValue::Int(2));
        assert!(CypherValue::Int(1) < CypherValue::Float(1.5));
        assert!(CypherValue::Str("a".into()) < CypherValue::Str("b".into()));
    }

    #[test]
    fn int_float_equality_is_exact_past_2_pow_53() {
        // `9007199254740993` (= 2^53 + 1) is an exact i64 but rounds to
        // `9007199254740992.0` (= 2^53) as an f64. A lossy `(a as f64) == b`
        // cast made these compare EQUAL, which disagreed with the exact
        // numeric equivalence keys (so an index's presence silently changed
        // MATCH/MERGE results). They denote different numbers, so `=` must
        // say NOT equal.
        let big_int = CypherValue::Int(9_007_199_254_740_993);
        let near_float = CypherValue::Float(9_007_199_254_740_992.0);
        assert_ne!(big_int, near_float);
        assert_ne!(near_float, big_int);

        // The float DOES still equal the integer it exactly represents.
        assert_eq!(
            CypherValue::Int(9_007_199_254_740_992),
            CypherValue::Float(9_007_199_254_740_992.0)
        );

        // Small integral floats keep the ordinary `1 = 1.0` behavior.
        assert_eq!(CypherValue::Int(1), CypherValue::Float(1.0));
        assert_eq!(CypherValue::Int(0), CypherValue::Float(-0.0));
    }

    #[test]
    fn int_float_ordering_stays_consistent_with_equality() {
        // Whenever `partial_cmp` reports `Equal`, `==` must agree, and vice
        // versa, across the whole large-magnitude boundary. A stray `Equal`
        // from a lossy ordering cast (while `=` became exact) would be a latent
        // inconsistency.
        let probes = [
            (9_007_199_254_740_993_i64, 9_007_199_254_740_992.0_f64),
            (9_007_199_254_740_992, 9_007_199_254_740_992.0),
            (i64::MAX, 9_223_372_036_854_775_808.0), // 2^63, out of exact range
            (i64::MIN, -9_223_372_036_854_775_808.0), // -2^63, in exact range
            (0, -0.0),
            (1, 1.0),
            (2, 1.5),
            (1, 1.5),
        ];
        for (i, f) in probes {
            let iv = CypherValue::Int(i);
            let fv = CypherValue::Float(f);
            let eq = iv == fv;
            let cmp_eq = iv.partial_cmp(&fv) == Some(std::cmp::Ordering::Equal);
            assert_eq!(eq, cmp_eq, "eq/ord disagree for Int({i}) vs Float({f})");
            // Reverse direction must be the mirror image.
            let rev = fv.partial_cmp(&iv);
            assert_eq!(
                iv.partial_cmp(&fv),
                rev.map(std::cmp::Ordering::reverse),
                "forward/reverse ordering not antisymmetric for {i}/{f}"
            );
        }
        // 2^53 + 1 (Int) sits strictly above 2^53 (Float).
        assert!(
            CypherValue::Int(9_007_199_254_740_993) > CypherValue::Float(9_007_199_254_740_992.0)
        );
    }

    #[test]
    fn test_display() {
        assert_eq!(format!("{}", CypherValue::Null), "null");
        assert_eq!(format!("{}", CypherValue::Bool(true)), "true");
        assert_eq!(format!("{}", CypherValue::Int(42)), "42");
        assert_eq!(format!("{}", CypherValue::Float(3.0)), "3.0");
        assert_eq!(format!("{}", CypherValue::Str("hi".into())), "\"hi\"");
    }

    #[test]
    #[allow(clippy::approx_constant)]
    fn test_as_float_promotion() {
        assert_eq!(CypherValue::Int(5).as_float(), Some(5.0));
        assert_eq!(CypherValue::Float(3.14).as_float(), Some(3.14));
        assert_eq!(CypherValue::Str("x".into()).as_float(), None);
    }

    #[test]
    fn test_three_valued_logic() {
        assert_eq!(CypherValue::Null.to_bool_3vl(), None);
        assert_eq!(CypherValue::Bool(true).to_bool_3vl(), Some(true));
        assert_eq!(CypherValue::Bool(false).to_bool_3vl(), Some(false));
        assert_eq!(CypherValue::Int(0).to_bool_3vl(), Some(true));
    }

    #[test]
    fn test_iso_duration_display() {
        assert_eq!(format!("{}", IsoDuration::new(0, 0, 0, 0)), "PT0S");
        assert_eq!(format!("{}", IsoDuration::new(14, 0, 0, 0)), "P1Y2M");
        assert_eq!(format!("{}", IsoDuration::new(0, 5, 3661, 0)), "P5DT1H1M1S");
        // Negative time components carry the sign per component.
        assert_eq!(
            format!("{}", IsoDuration::new(0, 0, -3661, -500_000_000)),
            "PT-1H-1M-1.5S"
        );
        // Mixed-sign seconds/nanoseconds normalize to a single sign.
        assert_eq!(
            format!("{}", IsoDuration::new(0, 0, 1, -1_500_000_000)),
            "PT-0.5S"
        );
    }

    #[test]
    fn test_iso_duration_display_extreme_magnitudes() {
        // Temporal10 [10] magnitude: duration({years: 1000000, ...}).
        assert_eq!(
            format!("{}", IsoDuration::new(12_000_000, 0, 0, 0)),
            "P1000000Y"
        );
        assert_eq!(
            format!("{}", IsoDuration::new(-12_000_000, 0, 0, 0)),
            "P-1000000Y"
        );
        // seconds * 1e9 overflows i64 at these magnitudes; the combined
        // seconds/nanos math must stay correct via i128 intermediates.
        assert_eq!(
            format!("{}", IsoDuration::new(0, 0, i64::MAX, 999_999_999)),
            "PT2562047788015215H30M7.999999999S"
        );
        assert_eq!(
            format!("{}", IsoDuration::new(0, 0, i64::MIN, -999_999_999)),
            "PT-2562047788015215H-30M-8.999999999S"
        );
        // Full engine-representable stack: 1e6-scale years plus extreme time.
        assert_eq!(
            format!("{}", IsoDuration::new(12_000_000, 0, i64::MAX, 999_999_999)),
            "P1000000YT2562047788015215H30M7.999999999S"
        );
        assert_eq!(
            format!(
                "{}",
                IsoDuration::new(-12_000_000, 0, i64::MIN, -999_999_999)
            ),
            "P-1000000YT-2562047788015215H-30M-8.999999999S"
        );
    }

    #[test]
    fn test_point_display() {
        let p = PointValue::wgs84_2d(-73.9857, 40.7484);
        assert_eq!(
            format!("{p}"),
            "point({srid: 4326, x: -73.9857, y: 40.7484})"
        );
    }

    #[test]
    fn test_from_conversions() {
        let v: CypherValue = 42i64.into();
        assert_eq!(v, CypherValue::Int(42));

        let v: CypherValue = "hello".into();
        assert_eq!(v, CypherValue::Str("hello".to_string()));

        let v: CypherValue = true.into();
        assert_eq!(v, CypherValue::Bool(true));

        let v: CypherValue = None::<i64>.into();
        assert_eq!(v, CypherValue::Null);
    }

    #[test]
    fn test_float_display_infinity_and_nan() {
        // ADR-0858: non-finite floats render through `float_text` as
        // `Infinity`/`-Infinity`/`NaN`, matching Neo4j and `toString()`.
        assert_eq!(format!("{}", CypherValue::Float(f64::INFINITY)), "Infinity");
        assert_eq!(
            format!("{}", CypherValue::Float(f64::NEG_INFINITY)),
            "-Infinity"
        );
        assert_eq!(format!("{}", CypherValue::Float(f64::NAN)), "NaN");
        // Ordinary finite floats are unaffected.
        assert_eq!(format!("{}", CypherValue::Float(2.0)), "2.0");
        assert_eq!(format!("{}", CypherValue::Float(1.5)), "1.5");
        assert_eq!(format!("{}", CypherValue::Float(0.0)), "0.0");
        assert_eq!(format!("{}", CypherValue::Float(-0.0)), "-0.0");
    }

    // ---- CIP-200 VECTOR runtime value type ----

    #[test]
    fn test_vector_display() {
        let v = CypherValue::vector(
            VectorCoordKind::Int64,
            VectorCoords::from_int(vec![1i64, 2, 3]),
        );
        assert_eq!(format!("{v}"), "vector([1, 2, 3], 3, INTEGER64 NOT NULL)");

        let float_v = CypherValue::vector(
            VectorCoordKind::Float32,
            VectorCoords::from_f32(vec![1.0f32, 2.5]),
        );
        assert_eq!(
            format!("{float_v}"),
            "vector([1.0, 2.5], 2, FLOAT32 NOT NULL)"
        );

        let f64_v = CypherValue::vector(
            VectorCoordKind::Float64,
            VectorCoords::from_f64(vec![1.0, 2.0]),
        );
        assert_eq!(
            format!("{f64_v}"),
            "vector([1.0, 2.0], 2, FLOAT64 NOT NULL)"
        );
    }

    #[test]
    fn test_vector_equality_compares_coord_dim_and_values() {
        let a = CypherValue::vector(
            VectorCoordKind::Int32,
            VectorCoords::from_int(vec![1i64, 2]),
        );
        let same = a.clone();
        assert_eq!(a, same);

        let different_coord = CypherValue::vector(
            VectorCoordKind::Int64,
            VectorCoords::from_int(vec![1i64, 2]),
        );
        assert_ne!(a, different_coord);

        let different_values = CypherValue::vector(
            VectorCoordKind::Int32,
            VectorCoords::from_int(vec![2i64, 1]),
        );
        assert_ne!(a, different_values);

        // A vector is never equal to a plain list, even with identical
        // element values.
        let list = CypherValue::List(vec![CypherValue::Int(1), CypherValue::Int(2)]);
        assert_ne!(a, list);
    }

    #[test]
    fn test_vector_type_name_and_ordering_is_unordered() {
        let a = CypherValue::vector(VectorCoordKind::Int32, VectorCoords::from_int(vec![1i64]));
        let b = a.clone();
        assert_eq!(a.type_name(), "VECTOR");
        // `CypherValue::partial_cmp` deliberately has no Vector<->Vector
        // arm: the CIP-200 `</>/<=/>=` three-valued-logic special case
        // (always null except `<=`/`>=` on equal vectors) is handled at
        // the comparison-operator level, not via `PartialOrd`.
        assert_eq!(a.partial_cmp(&b), None);
    }

    #[test]
    fn test_vector_coord_kind_order_rank() {
        // Coordinate-type ordering rank: INTEGER8 < INTEGER16 < INTEGER32 <
        // INTEGER64 < BFLOAT16 < FLOAT16 < FLOAT32 < FLOAT64.
        assert!(VectorCoordKind::Int8.order_rank() < VectorCoordKind::Int16.order_rank());
        assert!(VectorCoordKind::Int16.order_rank() < VectorCoordKind::Int32.order_rank());
        assert!(VectorCoordKind::Int32.order_rank() < VectorCoordKind::Int64.order_rank());
        assert!(VectorCoordKind::Int64.order_rank() < VectorCoordKind::BFloat16.order_rank());
        assert!(VectorCoordKind::BFloat16.order_rank() < VectorCoordKind::Float16.order_rank());
        assert!(VectorCoordKind::Float16.order_rank() < VectorCoordKind::Float32.order_rank());
        assert!(VectorCoordKind::Float32.order_rank() < VectorCoordKind::Float64.order_rank());
    }

    #[test]
    fn narrow_float_rounds_to_the_coordinate_precision() {
        use VectorCoordKind::*;
        // FLOAT16: 10 mantissa bits (0.1 -> 0.0999755859375), range ±65504.
        assert_eq!(Float16.narrow_float(1.0), Some(1.0));
        assert_eq!(Float16.narrow_float(0.1), Some(0.0999755859375));
        assert_eq!(Float16.narrow_float(65504.0), Some(65504.0));
        assert_eq!(Float16.narrow_float(65520.0), None);
        assert_eq!(Float16.narrow_float(2f64.powi(-24)), Some(2f64.powi(-24)));
        assert_eq!(Float16.narrow_float(2f64.powi(-25)), Some(0.0));
        // BFLOAT16: the top 16 bits of a binary32, subnormals included.
        assert_eq!(BFloat16.narrow_float(1.0), Some(1.0));
        assert_eq!(BFloat16.narrow_float(257.0), Some(256.0));
        assert_eq!(
            BFloat16.narrow_float(3.3895314e38),
            Some(3.3895314e38f32 as f64)
        );
        assert_eq!(BFloat16.narrow_float(1e39), None);
        // 9.18e-41 is a bfloat16 subnormal: the smallest one, 2^-136.
        assert_eq!(BFloat16.narrow_float(9.18e-41), Some(9.183549615799121e-41));
        // FLOAT32/FLOAT64 and the integer kinds.
        assert_eq!(Float32.narrow_float(0.1), Some(0.1f32 as f64));
        assert_eq!(Float64.narrow_float(0.1), Some(0.1));
        assert_eq!(Int8.narrow_float(1.0), None);
        assert_eq!(Float16.narrow_float(f64::NAN), None);
    }

    #[test]
    fn is_exact_holds_only_for_values_the_kind_spells_unchanged() {
        use VectorCoordKind::*;
        // 0.1 loses precision in every narrower kind; FLOAT64 keeps every
        // finite value, so only its non-finite input is inexact.
        assert!(!Float16.is_exact(0.1));
        assert!(!BFloat16.is_exact(0.1));
        assert!(!Float32.is_exact(0.1));
        assert!(Float64.is_exact(0.1));
        assert!(Float16.is_exact(0.0999755859375));
        assert!(BFloat16.is_exact(256.0));
        assert!(Float32.is_exact(0.1f32 as f64));
        for kind in [Float16, BFloat16, Float32, Float64] {
            assert!(!kind.is_exact(f64::INFINITY), "{kind:?}");
            assert!(!kind.is_exact(f64::NAN), "{kind:?}");
        }
        // Integer kinds never admit a float coordinate.
        assert!(!Int8.is_exact(1.0));
    }
}
