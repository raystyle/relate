//! The `vector{dimensions:N}` header type and its cell coercion (ADR-0724):
//! the declared type, the recognizer of its spelling, and the CSV-text and
//! Parquet-list cells that become `VECTOR` values. `coordinateType` is
//! optional (ADR-0821): omitted, the vector stores under
//! `DEFAULT_STORED_VECTOR_KIND` (FLOAT16, ADR-0772); declared, it is honored
//! exactly and keeps Neo4j's six-name vocabulary.

use relate_core::{Value, VectorCoordKind};
use relate_model::{
    dimension_range_text, Coord, CoordError, VectorCoords, DEFAULT_STORED_VECTOR_KIND,
    VECTOR_DIMENSION_RANGE,
};

use super::{Cell, CELL_SEPARATOR};

/// A parsed vector type: the coordinate kind when the header declared one,
/// and the dimension every value must have. `coord` is `None` for an omitted
/// `coordinateType`; the value then stores under
/// [`DEFAULT_STORED_VECTOR_KIND`] (ADR-0772).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VectorSpec {
    pub coord: Option<VectorCoordKind>,
    pub dimensions: u16,
}

impl VectorSpec {
    /// Neo4j's coordinate-type names (`float` is 32-bit); the reduced-float
    /// kinds are not admitted. The one table both directions read.
    const KINDS: [(&'static str, VectorCoordKind); 6] = [
        ("byte", VectorCoordKind::Int8),
        ("short", VectorCoordKind::Int16),
        ("int", VectorCoordKind::Int32),
        ("long", VectorCoordKind::Int64),
        ("float", VectorCoordKind::Float32),
        ("double", VectorCoordKind::Float64),
    ];

    /// The header grammar, as every message spells it: the one required key,
    /// with the optional coordinate type named beside it.
    pub(super) const SYNTAX: &'static str = "vector{coordinateType:TYPE,dimensions:N}";

    fn kind(token: &str) -> Option<VectorCoordKind> {
        Self::KINDS
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(token))
            .map(|(_, kind)| *kind)
    }

    /// The kind values store under: the declared one, or the undeclared
    /// default (ADR-0772).
    pub(crate) fn stored_kind(self) -> VectorCoordKind {
        self.coord.unwrap_or(DEFAULT_STORED_VECTOR_KIND)
    }

    /// The admitted spelling of a declared kind. `parse` produced `coord`
    /// from `KINDS`, so the lookup cannot miss.
    fn kind_name(coord: VectorCoordKind) -> &'static str {
        Self::KINDS
            .iter()
            .find(|(_, kind)| *kind == coord)
            .map(|(name, _)| *name)
            .expect("KINDS admits every declared coordinate type")
    }

    /// The one usage sentence, shared with the CLI help through
    /// [`vector_header_help`].
    fn usage() -> String {
        format!("write {} — {}", Self::SYNTAX, vector_header_help())
    }

    /// Parse `vector{coordinateType:float,dimensions:3}` (keys in either
    /// order, spaces allowed). `dimensions` is required; `coordinateType` is
    /// optional and stays `None`, resolving to [`DEFAULT_STORED_VECTOR_KIND`]
    /// at the coercion site.
    pub(super) fn parse(token: &str) -> Result<Self, String> {
        let usage = &Self::usage();
        let body = vector_body(token)
            .and_then(|r| r.strip_suffix('}'))
            .ok_or_else(|| format!("a vector type needs its braces: {usage}"))?;
        let (mut coord, mut dimensions) = (None, None);
        for entry in body.split(',').map(str::trim).filter(|e| !e.is_empty()) {
            let (key, value) = entry
                .split_once(':')
                .ok_or_else(|| format!("'{entry}' is not key:value; {usage}"))?;
            match key.trim().to_ascii_lowercase().as_str() {
                "coordinatetype" => {
                    if coord.is_some() {
                        return Err("coordinateType is given twice".to_string());
                    }
                    coord = Some(Self::kind(value.trim()).ok_or_else(|| {
                        format!(
                            "'{}' is not a vector coordinate type; {usage}",
                            value.trim()
                        )
                    })?);
                }
                "dimensions" => {
                    if dimensions.is_some() {
                        return Err("dimensions is given twice".to_string());
                    }
                    let n: i64 = value
                        .trim()
                        .parse()
                        .map_err(|_| format!("'{}' is not a dimension count", value.trim()))?;
                    dimensions = Some(
                        VECTOR_DIMENSION_RANGE
                            .contains(&n)
                            .then_some(n as u16)
                            .ok_or_else(|| {
                                format!("dimensions must be {}, not {n}", dimension_range_text())
                            })?,
                    );
                }
                other => return Err(format!("unknown vector key '{other}'; {usage}")),
            }
        }
        match dimensions {
            Some(dimensions) => Ok(Self { coord, dimensions }),
            None => Err(format!("a vector type needs dimensions; {usage}")),
        }
    }

    /// The header spelling as written: the declared kind, or the minimal
    /// `vector{dimensions:N}` — both spellings the parser accepts.
    pub(super) fn label(self) -> String {
        match self.coord {
            Some(coord) => format!(
                "vector{{coordinateType:{},dimensions:{}}}",
                Self::kind_name(coord),
                self.dimensions
            ),
            None => format!("vector{{dimensions:{}}}", self.dimensions),
        }
    }
}

/// The vector header's rules in one sentence — the admitted coordinate-type
/// names, the undeclared default, and the dimension range — derived from this
/// module's one vocabulary table and the model's constants. The CLI help and
/// the parser's own messages both read it, so a default flip or a range change
/// moves the prose with it.
pub fn vector_header_help() -> String {
    let names: Vec<&str> = VectorSpec::KINDS.iter().map(|(name, _)| *name).collect();
    format!(
        "coordinateType is optional ({}; omitted stores {}, rounded), dimensions is {}",
        names.join(", "),
        DEFAULT_STORED_VECTOR_KIND.canonical_name(),
        dimension_range_text()
    )
}

/// What follows the `vector{` head of a type token (the rest of the braces),
/// or `None` when the token is not a vector spelling. The one recognizer:
/// the case-insensitive head is matched on a char boundary, so any cell text
/// is safe to ask.
pub(super) fn vector_body(token: &str) -> Option<&str> {
    let t = token.trim();
    t.get(..6)?.eq_ignore_ascii_case("vector").then_some(())?;
    t[6..].trim_start().strip_prefix('{')
}

/// Whether a type token spells a vector.
pub(super) fn is_vector_token(token: &str) -> bool {
    vector_body(token).is_some()
}

/// One parsed coordinate, before it meets its kind's rules.
#[derive(Clone, Copy)]
enum Num {
    I(i64),
    F(f64),
}

/// A CSV cell's `;`-separated coordinates as a `VECTOR` value.
pub(super) fn from_text(spec: VectorSpec, text: &str) -> Result<Value, String> {
    let nums = text
        .split(CELL_SEPARATOR)
        .map(|part| {
            let part = part.trim();
            part.parse::<i64>()
                .map(Num::I)
                .or_else(|_| part.parse::<f64>().map(Num::F))
                .map_err(|_| format!("'{part}' is not a number"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    vector_value(spec, &nums)
}

/// A Parquet list cell's numeric elements as a `VECTOR` value.
pub(super) fn from_list(spec: VectorSpec, items: &[Cell]) -> Result<Value, String> {
    let nums = items
        .iter()
        .map(|c| match c {
            Cell::Int(i) => Ok(Num::I(*i)),
            Cell::Float(f) => Ok(Num::F(*f)),
            other => Err(format!(
                "a {} element cannot be a vector coordinate",
                other.kind()
            )),
        })
        .collect::<Result<Vec<_>, _>>()?;
    vector_value(spec, &nums)
}

/// Build a `VECTOR` value: the length must be the declared dimension, and
/// every coordinate follows the kind's rules through the model's one typed
/// producer loop (`VectorCoords::coerce_coords`: an integer keeps its width
/// under an integer kind and widens exactly under a float kind, floats are
/// rounded to the kind's precision, a non-finite or overflowing value is
/// refused).
fn vector_value(spec: VectorSpec, nums: &[Num]) -> Result<Value, String> {
    if nums.len() != usize::from(spec.dimensions) {
        return Err(format!(
            "has {} coordinates, the column declares {}",
            nums.len(),
            spec.dimensions
        ));
    }
    let kind = spec.stored_kind();
    let coords = nums.iter().map(|num| match *num {
        Num::I(i) => Coord::I(i),
        Num::F(f) => Coord::F(f),
    });
    let packed = VectorCoords::coerce_coords(kind, coords).map_err(|(at, reason)| {
        // An integer outside an integer kind's width names the declared
        // header, as this boundary always has; every other failure speaks
        // the one per-reason sentence.
        if kind.is_integer() && reason == CoordError::Overflow {
            format!("coordinate {at} is outside {}", spec.label())
        } else {
            coord_error(at, reason)
        }
    })?;
    Ok(Value::vector(kind, packed))
}

fn coord_error(at: usize, e: CoordError) -> String {
    match e {
        CoordError::NonFinite => format!("coordinate {at} is not finite"),
        // For a float kind `coerce` rounds, so `Inexact` here is the
        // narrowing overflow (its only remaining cause) — the range message
        // reads the value's failure, not a precision complaint.
        CoordError::Overflow | CoordError::Inexact => {
            format!("coordinate {at} is outside the coordinate type's range")
        }
    }
}
