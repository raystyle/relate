use std::sync::Arc;

use relate_core::temporal::{parse_iso, Temporal};
use relate_core::Value;

use super::point;
use super::vector::{self, VectorSpec};
use super::{Cell, IdType, PropSpec, ResolvedColumn, ScalarType, CELL_SEPARATOR};

#[derive(Hash, PartialEq, Eq, Debug)]
pub(crate) enum IdKey {
    Int(i64),
    Str(Arc<str>),
}

impl std::fmt::Display for IdKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Int(i) => write!(f, "{i}"),
            Self::Str(s) => f.write_str(s),
        }
    }
}

pub(crate) fn col_err(column: &str, reason: impl std::fmt::Display) -> String {
    format!("column '{column}': {reason}")
}

pub(crate) fn coerce_col(
    column: &ResolvedColumn,
    cell: &Cell,
    spec: PropSpec,
) -> Result<Option<Value>, String> {
    coerce(cell, spec).map_err(|e| col_err(&column.display_name(), e))
}

pub(crate) fn coerce_id(
    column: &str,
    cell: &Cell,
    ty: IdType,
    what: &str,
) -> Result<IdKey, String> {
    let err = |msg: String| col_err(column, msg);
    if cell.is_missing() {
        return Err(err(format!("the {what} is empty")));
    }
    match (cell, ty) {
        (Cell::Int(i), IdType::Integer) => Ok(IdKey::Int(*i)),
        (Cell::Str(s), IdType::Integer) => s
            .trim()
            .parse()
            .map(IdKey::Int)
            .map_err(|_| err(format!("'{s}' is not a valid int"))),
        (other, IdType::Integer) => Err(err(cannot_read(other, "int"))),
        (cell, IdType::Text) => cell
            .text()
            .map(|text| IdKey::Str(Arc::from(&*text)))
            .ok_or_else(|| err(cannot_read(cell, "string"))),
    }
}

pub(crate) fn coerce(cell: &Cell, spec: PropSpec) -> Result<Option<Value>, String> {
    if cell.is_missing() {
        return Ok(None);
    }
    match (cell, spec) {
        (Cell::Str(s), PropSpec::Array(ty)) => {
            let items = s
                .split(CELL_SEPARATOR)
                .map(|part| scalar_text(part, ty))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Some(Value::List(Arc::new(items))))
        }
        (other, PropSpec::Array(ty)) => Err(cannot_read(other, &format!("{}[]", ty.name()))),
        (other, PropSpec::Scalar(ty)) => scalar(other, ty).map(Some),
        (Cell::Str(s), PropSpec::Vector(v)) => vector::from_text(v, s).map(Some),
        (Cell::List(items), PropSpec::Vector(v)) => vector::from_list(v, items).map(Some),
        (other, PropSpec::Vector(_)) => Err(cannot_read(other, "vector")),
        (Cell::Str(s), PropSpec::Point(p)) => point::from_text(p, s).map(Some),
        (other, PropSpec::Point(_)) => Err(cannot_read(other, "point")),
        (Cell::Str(s), PropSpec::PointArray(p)) => point::array_from_text(p, s).map(Some),
        (other, PropSpec::PointArray(_)) => Err(cannot_read(other, "point[]")),
    }
}

pub(super) fn parse_bool(s: &str) -> Option<bool> {
    match s.trim() {
        "true" | "TRUE" | "True" => Some(true),
        "false" | "FALSE" | "False" => Some(false),
        _ => None,
    }
}

/// The temporal forms an import stores: a calendar date, a local datetime,
/// or an instant with a fixed offset (a `Z` zone is the zero offset). A
/// far-year form or a named time zone is refused rather than narrowed.
fn storable(t: Temporal) -> Result<Temporal, String> {
    match t {
        t @ (Temporal::Date(_)
        | Temporal::LocalDateTime(_)
        | Temporal::DateTime { zone: None, .. }) => Ok(t),
        Temporal::DateTime {
            utc,
            offset: 0,
            zone: Some(z),
        } if z == "Z" => Ok(Temporal::DateTime {
            utc,
            offset: 0,
            zone: None,
        }),
        other => Err(format!(
            "{} is not importable: use a date, a local datetime or a datetime with a fixed offset (no named zone, years within ±262142)",
            other.iso_string()
        )),
    }
}

fn scalar_text(s: &str, ty: ScalarType) -> Result<Value, String> {
    let bad = |what: &str| format!("'{s}' is not a valid {what}");
    match ty {
        ScalarType::String => Ok(Value::String(Arc::from(s))),
        ScalarType::Int => s.trim().parse().map(Value::Int).map_err(|_| bad("int")),
        ScalarType::Float => s.trim().parse().map(Value::Float).map_err(|_| bad("float")),
        ScalarType::Bool => parse_bool(s).map(Value::Bool).ok_or_else(|| bad("boolean")),
        ScalarType::Date | ScalarType::LocalDateTime | ScalarType::DateTime => temporal_text(s, ty),
    }
}

fn scalar(cell: &Cell, ty: ScalarType) -> Result<Value, String> {
    match (cell, ty) {
        (Cell::Str(s), ty) => scalar_text(s, ty),
        (Cell::Int(i), ScalarType::Int) => Ok(Value::Int(*i)),
        (Cell::Int(i), ScalarType::Float) => {
            let f = *i as f64;
            if f as i128 == i128::from(*i) {
                Ok(Value::Float(f))
            } else {
                Err(format!("{i} is not exactly representable as a float"))
            }
        }
        (Cell::Float(f), ScalarType::Float) => Ok(Value::Float(*f)),
        (Cell::Bool(b), ScalarType::Bool) => Ok(Value::Bool(*b)),
        (Cell::List(_), _) => Err(format!(
            "a list column must be declared as {}, not {}",
            VectorSpec::SYNTAX,
            ty.name()
        )),
        (cell, ScalarType::String) => cell
            .text()
            .map(|text| Value::String(Arc::from(&*text)))
            .ok_or_else(|| cannot_read(cell, ty.name())),
        (Cell::Temporal(t), want) if ScalarType::of_temporal(t) == Some(want) => {
            Ok(Value::temporal(t.clone()))
        }
        (cell, ty) => Err(cannot_read(cell, ty.name())),
    }
}

fn cannot_read(cell: &Cell, target: &str) -> String {
    format!("a {} value cannot be read as {target}", cell.kind())
}

fn temporal_text(text: &str, ty: ScalarType) -> Result<Value, String> {
    let kind = ty.name();
    let parsed =
        parse_iso(kind, text).map_err(|e| format!("'{text}' is not a valid {kind}: {e}"))?;
    storable(parsed).map(Value::temporal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coerces_scalars_arrays_ids_and_rejects_mismatched_shapes() {
        assert_eq!(
            coerce(
                &Cell::Str("a;b".into()),
                PropSpec::Array(ScalarType::String)
            )
            .unwrap()
            .unwrap(),
            Value::List(Arc::new(vec![
                Value::String("a".into()),
                Value::String("b".into())
            ]))
        );
        assert!(coerce(&Cell::Int(7), PropSpec::Array(ScalarType::Int))
            .unwrap_err()
            .contains("cannot be read as int[]"));
        assert!(coerce(&Cell::Str("x".into()), PropSpec::Scalar(ScalarType::Int)).is_err());
        assert!(coerce(&Cell::Int(i64::MAX), PropSpec::Scalar(ScalarType::Float)).is_err());
        assert!(coerce(&Cell::Int(1 << 53), PropSpec::Scalar(ScalarType::Float)).is_ok());
        assert_eq!(
            coerce(&Cell::Float(1.5), PropSpec::Scalar(ScalarType::String))
                .unwrap()
                .unwrap(),
            Value::String("1.5".into())
        );
        assert_eq!(
            coerce(&Cell::Str(String::new()), PropSpec::Scalar(ScalarType::Int)).unwrap(),
            None
        );
        assert_eq!(
            coerce_id("id:ID(P)", &Cell::Str("42".into()), IdType::Integer, "id").unwrap(),
            IdKey::Int(42)
        );
        assert_eq!(
            coerce_id("id:ID(P)", &Cell::Int(7), IdType::Text, "id").unwrap(),
            IdKey::Str(Arc::from("7"))
        );
        assert!(coerce_id("id:ID(P)", &Cell::Null, IdType::Integer, "id")
            .unwrap_err()
            .contains("column 'id:ID(P)': the id is empty"));
    }
}
