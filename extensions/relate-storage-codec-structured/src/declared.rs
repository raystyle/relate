//! The type the ontology declares for each mapped property, and how a
//! cell reaches it. A document cell is typed by its syntax and takes a
//! lossless coercion: an integer where a `FLOAT` is declared becomes the
//! float it equals, an ISO-8601 string where a temporal type is declared
//! becomes that temporal value. A text cell (CSV, line) is a string unless
//! a type is declared, and then is parsed from its text. A value no step
//! fits refuses the decode. Writing back takes the inverse steps: a
//! temporal value is written as its ISO text, a text cell as the text
//! its value reads back from.

use std::borrow::Cow;

use ontology_graph_spec::model::property::Neo4jType;
use relate_core::temporal::{parse_stored_iso, TemporalKind};
use relate_core::{bare_type_name, cypher_to_value, value_to_cypher, Value};
use relate_model::CypherValue;

use crate::keys::KeyValue;

/// A cell as read: a text cell's text (typed by its column's use), or a
/// document cell's value as its syntax types it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Raw {
    Text(String),
    Value(CypherValue),
}

/// The type a node key property is declared: a key value is one of the two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyKind {
    Str,
    Int,
}

impl KeyKind {
    /// The key value `value` is, when it is of this kind.
    pub fn value(self, value: &CypherValue) -> Option<KeyValue> {
        match (self, value) {
            (KeyKind::Str, CypherValue::Str(s)) => Some(KeyValue::Str(s.clone())),
            (KeyKind::Int, CypherValue::Int(i)) => Some(KeyValue::Int(*i)),
            _ => None,
        }
    }

    pub fn token(self) -> &'static str {
        match self {
            KeyKind::Str => "STRING",
            KeyKind::Int => "INTEGER",
        }
    }
}

/// A declared property type from the canonical document (`FLOAT`,
/// `LIST<DATE>`, `ANY`, …) and what decoding checks against it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Declared {
    token: &'static str,
    shape: Shape,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    Any,
    One(Leaf),
    List(Leaf),
}

/// A scalar type: the four a file spells natively, the temporal kinds
/// parsed from ISO text, and the declared types no file value fits
/// (`POINT`, `UUID`, `VECTOR<…>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leaf {
    Boolean,
    String,
    Integer,
    Float,
    Temporal(TemporalKind),
    Unreadable,
}

/// Where a decoded value misses its declared type: the whole value
/// (`item: None`) or one list item, and why.
pub(crate) struct Misfit {
    pub item: Option<usize>,
    pub detail: String,
}

impl TryFrom<Neo4jType> for Declared {
    type Error = String;

    /// The ontology's property type. The narrow numerics read as their
    /// full width, as the store's graph type widens them; a type the
    /// codec does not know is refused.
    fn try_from(ty: Neo4jType) -> Result<Self, String> {
        use Neo4jType as T;
        let shape = match ty {
            T::Any | T::ListAny => Shape::Any,
            T::Boolean => Shape::One(Leaf::Boolean),
            T::ListBoolean => Shape::List(Leaf::Boolean),
            T::String => Shape::One(Leaf::String),
            T::ListString => Shape::List(Leaf::String),
            T::Integer | T::Integer32 | T::Integer16 | T::Integer8 => Shape::One(Leaf::Integer),
            T::ListInteger | T::ListInteger32 | T::ListInteger16 | T::ListInteger8 => {
                Shape::List(Leaf::Integer)
            }
            T::Float | T::Float32 => Shape::One(Leaf::Float),
            T::ListFloat | T::ListFloat32 => Shape::List(Leaf::Float),
            T::Date => Shape::One(Leaf::Temporal(TemporalKind::Date)),
            T::ListDate => Shape::List(Leaf::Temporal(TemporalKind::Date)),
            T::Duration => Shape::One(Leaf::Temporal(TemporalKind::Duration)),
            T::ListDuration => Shape::List(Leaf::Temporal(TemporalKind::Duration)),
            T::LocalDatetime => Shape::One(Leaf::Temporal(TemporalKind::LocalDateTime)),
            T::ListLocalDatetime => Shape::List(Leaf::Temporal(TemporalKind::LocalDateTime)),
            T::LocalTime => Shape::One(Leaf::Temporal(TemporalKind::LocalTime)),
            T::ListLocalTime => Shape::List(Leaf::Temporal(TemporalKind::LocalTime)),
            T::ZonedDatetime => Shape::One(Leaf::Temporal(TemporalKind::DateTime)),
            T::ListZonedDatetime => Shape::List(Leaf::Temporal(TemporalKind::DateTime)),
            T::ZonedTime => Shape::One(Leaf::Temporal(TemporalKind::Time)),
            T::ListZonedTime => Shape::List(Leaf::Temporal(TemporalKind::Time)),
            T::Point
            | T::Uuid
            | T::VectorFloat
            | T::VectorFloat32
            | T::VectorInteger
            | T::VectorInteger32
            | T::VectorInteger16
            | T::VectorInteger8 => Shape::One(Leaf::Unreadable),
            T::ListPoint => Shape::List(Leaf::Unreadable),
            other => return Err(format!("declares the unknown type '{other}'")),
        };
        Ok(Self {
            token: ty.as_str(),
            shape,
        })
    }
}

impl Declared {
    /// `value` in the declared type, or where and why it does not fit.
    pub fn coerce(&self, value: CypherValue) -> Result<CypherValue, Misfit> {
        let misfit = |item, value: &CypherValue, leaf| Misfit {
            item,
            detail: self.misfit(value, leaf),
        };
        match (self.shape, value) {
            (Shape::Any, value) => Ok(value),
            (Shape::List(leaf), CypherValue::List(items)) => items
                .into_iter()
                .enumerate()
                .map(|(i, item)| {
                    let shown = item.clone();
                    leaf.coerce(item)
                        .ok_or_else(|| misfit(Some(i), &shown, Some(leaf)))
                })
                .collect::<Result<_, _>>()
                .map(CypherValue::List),
            (Shape::One(leaf), value) if !matches!(value, CypherValue::List(_)) => {
                let shown = value.clone();
                leaf.coerce(value)
                    .ok_or_else(|| misfit(None, &shown, Some(leaf)))
            }
            (_, value) => Err(misfit(None, &value, None)),
        }
    }

    /// A cell in the declared type.
    pub fn read(&self, raw: &Raw) -> Result<CypherValue, Misfit> {
        match raw {
            Raw::Text(text) => self.parse_text(text),
            Raw::Value(value) => self.coerce(value.clone()),
        }
    }

    /// A text cell's value in the declared type: the text itself when the
    /// type is `STRING`, `ANY` or undeclared, else the value it spells. A
    /// refusal never quotes the text.
    pub fn parse_text(&self, text: &str) -> Result<CypherValue, Misfit> {
        let value = match self.shape {
            Shape::Any => return Ok(CypherValue::Str(text.to_string())),
            Shape::One(leaf) => leaf.parse_text(text),
            Shape::List(_) => None,
        };
        value.ok_or_else(|| Misfit {
            item: None,
            detail: format!(
                "is declared {} but its text spells no such value",
                self.token
            ),
        })
    }

    /// The key kind of a type a node key may take: `STRING` or `INTEGER`.
    pub fn key_kind(&self) -> Option<KeyKind> {
        match self.shape {
            Shape::One(Leaf::String) => Some(KeyKind::Str),
            Shape::One(Leaf::Integer) => Some(KeyKind::Int),
            _ => None,
        }
    }

    pub fn token(&self) -> &'static str {
        self.token
    }

    /// Why `value` misses the declared type, naming types only: a cell may
    /// hold a secret (a `.env` line), so its value never reaches a refusal.
    fn misfit(&self, value: &CypherValue, leaf: Option<Leaf>) -> String {
        let actual = bare_type_name(&cypher_to_value(value));
        let why = match (leaf, value) {
            (Some(Leaf::Temporal(_)), CypherValue::Str(_)) => {
                ", which is no ISO-8601 value of the type"
            }
            (Some(Leaf::Float), CypherValue::Int(_)) => ", which no float equals",
            _ => "",
        };
        format!("is declared {} but holds {actual}{why}", self.token)
    }
}

impl Leaf {
    fn parse_text(self, text: &str) -> Option<CypherValue> {
        match self {
            Leaf::String => Some(CypherValue::Str(text.to_string())),
            Leaf::Boolean => match text {
                "true" => Some(CypherValue::Bool(true)),
                "false" => Some(CypherValue::Bool(false)),
                _ => None,
            },
            Leaf::Integer => text.parse().ok().map(CypherValue::Int),
            Leaf::Float => text
                .parse::<f64>()
                .ok()
                .filter(|f| f.is_finite())
                .map(CypherValue::Float),
            Leaf::Temporal(kind) => temporal(kind, text),
            Leaf::Unreadable => None,
        }
    }

    fn coerce(self, value: CypherValue) -> Option<CypherValue> {
        match (self, value) {
            (Leaf::Boolean, value @ CypherValue::Bool(_))
            | (Leaf::String, value @ CypherValue::Str(_))
            | (Leaf::Integer, value @ CypherValue::Int(_))
            | (Leaf::Float, value @ CypherValue::Float(_)) => Some(value),
            (Leaf::Float, CypherValue::Int(i)) => exact_float(i).map(CypherValue::Float),
            (Leaf::Temporal(kind), CypherValue::Str(s)) => temporal(kind, &s),
            _ => None,
        }
    }
}

/// The float equal to `i`, when one is.
fn exact_float(i: i64) -> Option<f64> {
    let f = i as f64;
    (f as i128 == i128::from(i)).then_some(f)
}

/// The `kind` value ISO text spells, when it spells one the property
/// model holds.
fn temporal(kind: TemporalKind, text: &str) -> Option<CypherValue> {
    let parsed = parse_stored_iso(kind, text).ok()?;
    let value = value_to_cypher(&Value::temporal(parsed));
    cypher_to_value(&value)
        .as_temporal()
        .is_some_and(|t| t.kind() == kind)
        .then_some(value)
}

/// `value` with every temporal written as its ISO text.
pub(crate) fn written(value: &CypherValue) -> Cow<'_, CypherValue> {
    match value {
        CypherValue::List(items) if items.iter().any(CypherValue::is_temporal) => {
            Cow::Owned(CypherValue::List(
                items
                    .iter()
                    .map(|item| written(item).into_owned())
                    .collect(),
            ))
        }
        value if value.is_temporal() => Cow::Owned(CypherValue::Str(
            cypher_to_value(value)
                .as_temporal()
                .expect("a temporal value crosses as a temporal")
                .iso_string(),
        )),
        value => Cow::Borrowed(value),
    }
}

/// Whether two values are the same value: floats by their bits, so a NaN
/// is itself and `-0.0` is not `0.0`.
pub(crate) fn same(a: &CypherValue, b: &CypherValue) -> bool {
    match (a, b) {
        (CypherValue::Float(x), CypherValue::Float(y)) => x.to_bits() == y.to_bits(),
        (CypherValue::List(x), CypherValue::List(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same(a, b))
        }
        _ => a == b,
    }
}

/// The cell text [`Declared::parse_text`] reads back as `value`.
pub(crate) fn text(value: &CypherValue) -> Result<String, String> {
    match written(value).as_ref() {
        CypherValue::Str(s) => Ok(s.clone()),
        CypherValue::Int(i) => Ok(i.to_string()),
        CypherValue::Bool(b) => Ok(b.to_string()),
        CypherValue::Float(f) if f.is_finite() => Ok(format!("{f:?}")),
        other => Err(format!(
            "a text cell cannot hold {}",
            bare_type_name(&cypher_to_value(other))
        )),
    }
}
