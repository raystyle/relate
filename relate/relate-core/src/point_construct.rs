//! The one `point()` construction core (ADR-0167, ADR-0445): a map of
//! coordinates and an optional CRS to a validated point value. The executor's
//! `point()` builtin and the bulk importer's `point` column type both call
//! [`point_from_map`], so neither keeps a copy of the key-family, CRS,
//! dimension and range rules.

use crate::{ArgumentFault, Error, ErrorKind, Result, Value, ValueMap};

/// Coordinate family of a point: planar cartesian (`x`/`y`) or geographic
/// WGS 84 (`latitude`/`longitude`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Family {
    Cartesian,
    Geographic,
}

impl Family {
    /// The family's three coordinate keys, from the model's one axis
    /// table (both spellings of each of the three axes) — the family
    /// selection probes the leading two, and the coordinate readers
    /// below name their keys from the same source.
    fn keys(self) -> [&'static str; 3] {
        relate_model::point::point_axis_keys(self == Family::Geographic)
    }

    /// The axis-2 keys this family reads, primary then optional fallback:
    /// cartesian takes `z` only (`height` is ignored), geographic takes `z`
    /// and, when it is absent, `height` — both spellings from the axis
    /// table. A present-but-wrong `height` is still type-checked eagerly
    /// when a valid `z` wins (Neo4j-verified, 22N27), so the reader checks
    /// the fallback whenever it exists.
    fn axis2_keys(self) -> (&'static str, Option<&'static str>) {
        let cartesian = Family::Cartesian.keys();
        match self {
            Family::Cartesian => (cartesian[2], None),
            Family::Geographic => (cartesian[2], Some(self.keys()[2])),
        }
    }
}

/// The one family selection: cartesian iff both leading cartesian keys
/// are present, else geographic iff both leading geographic keys are,
/// else the error — every key set and the error text derive from the two
/// families' own key tables, so a renamed axis cannot leave the probe or
/// the message spelling the old vocabulary.
fn family_from_map(map: &ValueMap) -> Result<Family> {
    let cartesian = Family::Cartesian.keys();
    let geographic = Family::Geographic.keys();
    for (family, keys) in [
        (Family::Cartesian, cartesian),
        (Family::Geographic, geographic),
    ] {
        if map.contains_key(keys[0]) && map.contains_key(keys[1]) {
            return Ok(family);
        }
    }
    // The geographic pair is written latitude-first, matching Neo4j's own
    // wording ("must contain 'latitude' and 'longitude'"), not the axis
    // table's x/y order the probe above used.
    Err(Error::argument_value_kind(
        ErrorKind::InvalidArgumentValue,
        format!(
            "point() requires either '{}' and '{}', or '{}' and '{}'",
            cartesian[0], cartesian[1], geographic[1], geographic[0]
        ),
    ))
}

/// The spatial reference identifier domain: exactly the four codes Neo4j's
/// `point()` accepts (ADR-0167).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Srid {
    Wgs84_2D,
    Wgs84_3D,
    Cartesian2D,
    Cartesian3D,
}

impl Srid {
    /// The whole four-code domain — the one table `from_code`, `from_name`
    /// and the two expected-list messages below derive from, so a new or
    /// renamed srid cannot leave a message advertising the old vocabulary.
    pub const ALL: [Srid; 4] = [
        Srid::Wgs84_2D,
        Srid::Wgs84_3D,
        Srid::Cartesian2D,
        Srid::Cartesian3D,
    ];

    /// The srid for a raw code; codes outside `point()`'s four have none
    /// (reachable only through the load surface's raw `SRID=`).
    pub fn from_code(code: i32) -> Option<Srid> {
        Self::ALL.into_iter().find(|srid| srid.code() == code)
    }

    /// Validate a raw code against the four-srid domain.
    fn from_i64(i: i64) -> Result<Srid> {
        i32::try_from(i)
            .ok()
            .and_then(Srid::from_code)
            .ok_or_else(|| {
                Error::argument_value_fault(
                    ArgumentFault::UnknownCrs,
                    format!(
                        "point() unknown srid {i}: expected one of {}",
                        Self::ALL
                            .iter()
                            .map(|srid| srid.code().to_string())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                )
            })
    }

    /// The srid's numeric code.
    pub fn code(self) -> i32 {
        match self {
            Srid::Wgs84_2D => 4326,
            Srid::Wgs84_3D => 4979,
            Srid::Cartesian2D => 7203,
            Srid::Cartesian3D => 9157,
        }
    }

    /// The CRS-name spelling of the same four-entry domain (`crs` is the
    /// name form of `srid`); the two matches are the one vocabulary the
    /// `ALL`-derived messages advertise.
    pub fn name(self) -> &'static str {
        // The one code-to-CRS-name mapping every surface shares.
        relate_model::wire::crs_name(self.code())
    }

    /// The axis family, from the model's one SRID table.
    pub fn family(self) -> Family {
        if relate_model::point::is_geographic(self.code()) {
            Family::Geographic
        } else {
            Family::Cartesian
        }
    }

    /// The dimensionality, from the model's one SRID table.
    pub fn is_3d(self) -> bool {
        relate_model::point::srid_dimension(self.code()) == Some(3)
    }

    /// The four CRS names Neo4j's `point()` accepts, case-insensitively:
    /// `crs` is the name spelling of the same four-code domain.
    pub fn from_name(name: &str) -> Result<Srid> {
        Self::ALL
            .into_iter()
            .find(|srid| srid.name().eq_ignore_ascii_case(name))
            .ok_or_else(|| {
                Error::argument_value_fault(
                    ArgumentFault::UnknownCrs,
                    format!(
                        "point() unknown crs '{name}': expected one of {}",
                        Self::ALL
                            .iter()
                            .map(|srid| format!("'{}'", srid.name()))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                )
            })
    }

    /// The srid Neo4j picks when the map has no `srid` key.
    fn default(family: Family, has_z: bool) -> Srid {
        match (family, has_z) {
            (Family::Geographic, false) => Srid::Wgs84_2D,
            (Family::Geographic, true) => Srid::Wgs84_3D,
            (Family::Cartesian, false) => Srid::Cartesian2D,
            (Family::Cartesian, true) => Srid::Cartesian3D,
        }
    }
}

/// The coordinate keys `point()` reads, derived from the shared axis
/// vocabulary beside `PointValue` (both spellings of each of the three
/// axes) — the one table the null short-circuit and the family selection
/// consult (LABS-752's one-table remedy; the readers below take their keys
/// from this set's members).
const COORDINATE_KEYS: [&str; 6] = {
    let axes = relate_model::point::POINT_AXES;
    let mut keys = [""; 6];
    let mut i = 0;
    while i < axes.len() {
        keys[i * 2] = axes[i].cartesian;
        keys[i * 2 + 1] = axes[i].geographic;
        i += 1;
    }
    keys
};

/// The case-folded `point()` keys (`z`, `height`, `crs`, `srid`).
const OPTION_KEYS: [&str; 4] = ["z", "height", "crs", "srid"];

/// A `point()` map read by the one key rule
/// (`relate_model::point::point_key_matches`): the family keys match
/// exactly (straight map reads); the four option keys ignore ASCII case and
/// are resolved once, in a single pass over the map. Two spellings of one
/// option key (`Z` beside `z`) are an error, as in Neo4j.
struct Keys<'a> {
    map: &'a ValueMap,
    options: [Option<&'a Value>; 4],
}

impl<'a> Keys<'a> {
    fn read(map: &'a ValueMap) -> Result<Self> {
        let mut options = [None; 4];
        for (key, value) in map.iter() {
            let Some(slot) = OPTION_KEYS
                .iter()
                .position(|canonical| relate_model::point::point_key_matches(canonical, key))
            else {
                continue;
            };
            if options[slot].replace(value).is_some() {
                return Err(Error::argument_value_kind(
                    ErrorKind::InvalidArgumentValue,
                    format!(
                        "point() key '{}' is given more than once",
                        OPTION_KEYS[slot]
                    ),
                ));
            }
        }
        Ok(Keys { map, options })
    }

    /// The value for the canonical key `key` — an option key from the
    /// resolved slots, any other key by exact match.
    fn get(&self, key: &str) -> Option<&'a Value> {
        match OPTION_KEYS.iter().position(|option| *option == key) {
            Some(slot) => self.options[slot],
            None => self.map.get(key),
        }
    }
}

/// A null in any key `point()` reads — a coordinate or the `crs`/`srid`
/// spelling — makes the whole point null (Neo4j-verified: "If any argument
/// … is null, null will be returned"). Checked before the family and type
/// rules, so `point({x: 1, y: null})` is null, not a type error — the same
/// rule the node predicates already apply to null points.
fn null_coordinate(keys: &Keys) -> bool {
    COORDINATE_KEYS
        .iter()
        .chain(&["crs", "srid"])
        .any(|key| matches!(keys.get(key), Some(Value::Null)))
}

/// Neo4j-verified construction rules: cartesian iff both `x` and `y` are
/// present, else geographic iff both `latitude` and `longitude` are present,
/// else an error. `crs` names the CRS (the name spelling of `srid`); other
/// extra properties are ignored.
///
/// `default_crs` is a column-level default CRS (the importer's
/// `point{crs:...}` header): it applies when the map names neither `crs` nor
/// `srid`; a map `srid` beside a default is an error, and a default whose
/// dimension disagrees with the coordinates is the dimension error.
pub fn point_from_map(map: &ValueMap, default_crs: Option<Srid>) -> Result<Value> {
    let keys = Keys::read(map)?;
    if null_coordinate(&keys) {
        return Ok(Value::Null);
    }
    let family = family_from_map(map)?;
    let axes = family.keys();
    // The family's leading two keys are its coordinate pair; only the
    // axis-2 read differs between families (`Family::axis2_keys`).
    let x = required_coordinate(&keys, axes[0])?;
    let y = required_coordinate(&keys, axes[1])?;
    let (axis2, fallback) = family.axis2_keys();
    let z = match fallback {
        None => coordinate(&keys, axis2)?,
        // The fallback is type-checked even when the primary wins.
        Some(fallback) => coordinate(&keys, axis2)?.or(coordinate(&keys, fallback)?),
    };
    let srid = resolve_srid(&keys, family, z, default_crs)?;
    // The stored-domain rule (longitude wrap, geographic latitude range) is
    // `relate_model::point`'s, shared with every wire decoder that reads a
    // point back, and keyed on the resolved SRID so a map and the WKT of the
    // same point pass the same rule.
    let point =
        relate_model::point::stored_point(srid.code(), x, y, z).map_err(|err| match err {
            relate_model::point::PointDomainError::InvalidLatitude => Error::argument_value_fault(
                ArgumentFault::InvalidLatitude,
                "point() latitude must be in the range [-90, 90]",
            ),
            relate_model::point::PointDomainError::NonFiniteCoordinate => {
                Error::argument_value_fault(
                    ArgumentFault::NonFiniteCoordinate,
                    "point() coordinate must be finite",
                )
            }
            relate_model::point::PointDomainError::InvalidDimension { srid } => {
                Error::argument_value_fault(
                    ArgumentFault::InvalidDimension,
                    format!("point() srid {srid} does not match the coordinate dimension"),
                )
            }
        })?;
    Ok(Value::point(point))
}

/// Resolve the map's CRS specification: `srid` is the code spelling and
/// `crs` the name spelling of the same four-code domain; both may be
/// present when they agree. Absent picks the family/dimension default; a
/// present value must match the coordinate dimension (3D srid iff `z` is
/// present), and geographic coordinates reject cartesian srids.
fn resolve_srid(
    keys: &Keys,
    family: Family,
    z: Option<f64>,
    default_crs: Option<Srid>,
) -> Result<Srid> {
    if default_crs.is_some() && keys.get("srid").is_some() {
        return Err(Error::argument_value_kind(
            ErrorKind::InvalidArgumentValue,
            "point() cannot specify both CRS and SRID: 'srid' is not read in a column with a default CRS",
        ));
    }
    // The named srid carries its own spelling, so the conflict error below
    // reads it from the pair instead of re-deriving it behind an invariant.
    let named: Option<(Srid, &str)> = match keys.get("crs") {
        None => None,
        Some(Value::String(name)) => Some((Srid::from_name(name)?, &**name)),
        Some(_) => {
            return Err(Error::argument_value_fault(
                ArgumentFault::WrongType,
                "point() 'crs' must be a string",
            ))
        }
    };
    let srid = match keys.get("srid") {
        None => match named.map(|(srid, _)| srid).or(default_crs) {
            Some(srid) => srid,
            None => return Ok(Srid::default(family, z.is_some())),
        },
        Some(Value::Int(i)) => {
            let srid = Srid::from_i64(*i)?;
            if let Some((named_srid, name)) = named {
                if named_srid != srid {
                    return Err(Error::argument_value_kind(
                        ErrorKind::InvalidArgumentValue,
                        format!("point() crs '{name}' conflicts with srid {}", srid.code()),
                    ));
                }
            }
            srid
        }
        Some(_) => {
            return Err(Error::argument_value_fault(
                ArgumentFault::WrongType,
                "point() 'srid' must be an integer",
            ))
        }
    };
    if srid.is_3d() != z.is_some() {
        return Err(Error::argument_value_fault(
            ArgumentFault::InvalidDimension,
            format!(
                "point() srid {} does not match the coordinate dimension",
                srid.code()
            ),
        ));
    }
    if family == Family::Geographic && srid.family() == Family::Cartesian {
        return Err(Error::argument_value_kind(
            ErrorKind::InvalidArgumentValue,
            "point() geographic coordinates require srid 4326 or 4979",
        ));
    }
    Ok(srid)
}

/// A coordinate key that may be absent; present values must be finite
/// numbers. Neo4j-verified (22N24): NaN and ±Infinity are rejected for
/// every coordinate key.
fn coordinate(keys: &Keys, key: &str) -> Result<Option<f64>> {
    let value = match keys.get(key) {
        None => return Ok(None),
        Some(Value::Int(i)) => *i as f64,
        Some(Value::Float(f)) => *f,
        Some(_) => return Err(coordinate_type_error(key)),
    };
    if !value.is_finite() {
        return Err(Error::argument_value_fault(
            ArgumentFault::NonFiniteCoordinate,
            format!("point() coordinate '{key}' must be finite"),
        ));
    }
    Ok(Some(value))
}

/// The one construction of the pinned wrong-type wording for a `point()`
/// coordinate key — the reader's wrong-typed case, and
/// `required_coordinate`'s own fallback for a key the family selection
/// proved present (unreachable there; see that function). ArgumentError
/// like every other `point()` argument rejection (see the module doc).
fn coordinate_type_error(key: &str) -> Error {
    Error::argument_value_fault(
        ArgumentFault::WrongType,
        format!("point() coordinate '{key}' must be a float or integer"),
    )
}

/// A coordinate key guaranteed present by the family selection
/// (`family_from_map` returns a family only when both its leading keys
/// are in the map, and `null_coordinate` has already run); a present
/// value that is not a number is the one reachable error.
fn required_coordinate(keys: &Keys, key: &str) -> Result<f64> {
    coordinate(keys, key)?.ok_or_else(|| coordinate_type_error(key))
}

#[cfg(test)]
#[path = "point_construct_tests.rs"]
mod tests;
