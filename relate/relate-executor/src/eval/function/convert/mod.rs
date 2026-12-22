//! Conversion builtins: `toString`/`toInteger`/`toFloat`/`toBoolean` and
//! their `OrNull` variants, the `toStringList`/`toFloatList`/
//! `toIntegerList` list conversions, plus the shared coercion helpers.
//! `toString()` renders every `LIST` value here, whatever spelling
//! produced it (ADR-0688) — the front end carries no list rejection for
//! it. String → number parsing lives in the [`string`]
//! submodule (ADR-0175).

use std::borrow::Cow;

use relate_core::{Error, Result, Value};

use super::{classify_value_text, ValueText};
use crate::eval::numeric::float_to_i64;
use crate::overlay::ExecGraph;

use string::{float_from_string, integer_from_string, DecimalInteger};

mod java_digits;
mod string;

pub(super) fn bi_tostring(graph: &ExecGraph<'_>, _n: &str, vals: Vec<Value>) -> Result<Value> {
    // The row's `ARITY_EXACTLY_ONE` contract rejects a second argument
    // before any argument is evaluated (LABS-785).
    to_string_value(graph, vals.first())
}

/// `toStringOrNull()`: a byte array (the one value without a string form)
/// is null, but a capacity refusal from rendering a container still
/// raises (ADR-0463) — only the type error maps to null.
pub(super) fn bi_tostringornull(
    graph: &ExecGraph<'_>,
    _n: &str,
    vals: Vec<Value>,
) -> Result<Value> {
    render_or_null(graph, vals.first())
}
pub(super) fn bi_toint(_graph: &ExecGraph<'_>, _n: &str, vals: Vec<Value>) -> Result<Value> {
    to_integer_value(vals.first())
}

pub(super) fn bi_tointegerornull(
    _graph: &ExecGraph<'_>,
    _n: &str,
    vals: Vec<Value>,
) -> Result<Value> {
    Ok(to_integer_value(vals.first()).unwrap_or(Value::Null))
}

pub(super) fn bi_tointegerlist(graph: &ExecGraph<'_>, _n: &str, vals: Vec<Value>) -> Result<Value> {
    convert_list(graph, &vals, ListProjection::Integer)
}

pub(super) fn bi_tofloat(_graph: &ExecGraph<'_>, _n: &str, vals: Vec<Value>) -> Result<Value> {
    to_float_value(vals.first())
}

pub(super) fn bi_tofloatornull(
    _graph: &ExecGraph<'_>,
    _n: &str,
    vals: Vec<Value>,
) -> Result<Value> {
    Ok(to_float_value(vals.first()).unwrap_or(Value::Null))
}

pub(super) fn bi_tofloatlist(graph: &ExecGraph<'_>, _n: &str, vals: Vec<Value>) -> Result<Value> {
    convert_list(graph, &vals, ListProjection::Float)
}

pub(super) fn bi_tostringlist(graph: &ExecGraph<'_>, _n: &str, vals: Vec<Value>) -> Result<Value> {
    convert_list(graph, &vals, ListProjection::String)
}

pub(super) fn bi_tobool(_graph: &ExecGraph<'_>, _n: &str, vals: Vec<Value>) -> Result<Value> {
    to_boolean_value(vals.first())
}

pub(super) fn bi_tobooleanornull(
    _graph: &ExecGraph<'_>,
    _n: &str,
    vals: Vec<Value>,
) -> Result<Value> {
    Ok(to_boolean_value(vals.first()).unwrap_or(Value::Null))
}

/// ADR-0497's `toBooleanList` add: the element-wise form of `toBoolean()`
/// (unconvertible elements become null, never an error).
pub(super) fn bi_tobooleanlist(graph: &ExecGraph<'_>, _n: &str, vals: Vec<Value>) -> Result<Value> {
    convert_list(graph, &vals, ListProjection::Boolean)
}

/// One `toStringList()` element: the `OrNull` spelling ([`render_or_null`])
/// with one element exception — null renders in display form (`"null"`)
/// instead of staying null. Every value without a string form becomes a
/// null element, the `OrNull` element rule ADR-0175 records.
fn to_string_element(graph: &ExecGraph<'_>, v: &Value) -> Result<Value> {
    match v {
        Value::Null => Ok(Value::String("null".into())),
        other => render_or_null(graph, Some(other)),
    }
}

/// The element projection a list conversion applies: `toIntegerList()`
/// truncates to integers, `toFloatList()` widens to floats,
/// `toBooleanList()` maps each element with the `toBoolean` rules, and
/// `toStringList()` renders each element with the scalar `toString()`
/// policy.
#[derive(Debug, PartialEq, Eq, Copy, Clone)]
enum ListProjection {
    Integer,
    Float,
    Boolean,
    String,
}

/// Shared body of `toIntegerList()`/`toFloatList()`/`toBooleanList()`/
/// `toStringList()`: convert a list or vector's elements per `projection`. A
/// VECTOR's coordinates are first normalised to FLOAT elements, so they
/// always convert through FLOAT, as in Neo4j (ADR-0168); a list's elements
/// are projected as they are by [`convert_element`].
fn convert_list(
    graph: &ExecGraph<'_>,
    vals: &[Value],
    projection: ListProjection,
) -> Result<Value> {
    let Some(value) = vals.first() else {
        return Ok(Value::Null);
    };
    if value.is_null() {
        return Ok(Value::Null);
    }
    let items: Cow<'_, [Value]> = match value {
        Value::List(xs) => Cow::Borrowed(xs.as_slice()),
        // The packed coordinates widen straight to the FLOAT values the
        // per-`Value` coercion produced (ADR-0706) — one synthesized
        // element per coordinate, no intermediate `Value` list beyond
        // the projection's own input.
        Value::Vector { coords, .. } => Cow::Owned(
            (0..coords.len())
                .map(|i| Value::Float(coords.coord_f64(i)))
                .collect(),
        ),
        _ => return Err(Error::ty("list conversion requires a list or vector")),
    };
    let converted = items
        .iter()
        .map(|v| convert_element(graph, v, projection))
        .collect::<Result<Vec<_>>>()?;
    Ok(Value::List(converted.into()))
}

/// One list element of `toIntegerList()`/`toFloatList()`/`toBooleanList()`/
/// `toStringList()`, converted with the scalar `OrNull` bodies
/// ([`to_integer_value`]/[`to_float_value`]/[`to_boolean_value`]/
/// [`to_string_element`]): Neo4j routes every element through the `OrNull`
/// paths (ADR-0175), so the scalar bodies' type errors become null
/// elements instead of raising — null stays null; a FLOAT converts per
/// ADR-0168 ([`float_to_i64`]: NaN → 0, saturate, truncate toward zero); a
/// BOOLEAN converts to 1/0 in `toIntegerList()` and to null in
/// `toFloatList()`; a string that fails to parse, including an
/// out-of-range numeric string, becomes a NULL element and never raises.
///
/// The string projection is the only fallible arm: the scalar numeric and
/// boolean bodies raise only value-level errors, which the `OrNull` rule
/// maps to null, while rendering a container can also refuse on the
/// expression allocation cap (ADR-0463), which is not value-level and so
/// propagates.
fn convert_element(graph: &ExecGraph<'_>, v: &Value, projection: ListProjection) -> Result<Value> {
    Ok(match projection {
        ListProjection::String => to_string_element(graph, v)?,
        ListProjection::Boolean => to_boolean_value(Some(v)).unwrap_or(Value::Null),
        ListProjection::Integer => to_integer_value(Some(v)).unwrap_or(Value::Null),
        ListProjection::Float => to_float_value(Some(v)).unwrap_or(Value::Null),
    })
}

/// The one `toString()` value-level type error — raised when a value's type
/// is not stringifiable in the statement's dialect (a byte array, the one
/// such kind). The authored detail is the one core constant.
fn tostring_type_error() -> Error {
    Error::invalid_argument_value(relate_core::TOSTRING_TYPE_ERROR_DETAIL)
}

/// The `toString()` spelling: null and absent input yield `Value::Null`;
/// a value with no string form (a byte array, ADR-0327) raises the type
/// error. Every `LIST` renders in display form, whatever spelling produced
/// it — the value layer owns the policy (ADR-0688, on ADR-0448's
/// principle). The rendering itself is [`render_text`].
fn to_string_value(graph: &ExecGraph<'_>, v: Option<&Value>) -> Result<Value> {
    match render_text(graph, v)? {
        Rendered::Text(value) => Ok(value),
        Rendered::NoStringForm => Err(tostring_type_error()),
    }
}

/// The `OrNull` spelling, the one place the mapping lives: a value with no
/// string form is null, while every error — a capacity refusal included —
/// reaches the caller unchanged. `toStringOrNull()` and the
/// `toStringList()` element arm both call it.
fn render_or_null(graph: &ExecGraph<'_>, v: Option<&Value>) -> Result<Value> {
    Ok(match render_text(graph, v)? {
        Rendered::Text(value) => value,
        Rendered::NoStringForm => Value::Null,
    })
}

/// What rendering a value to text produced: its string form (or the null
/// for null/absent input), or the one case with no string form.
enum Rendered {
    Text(Value),
    NoStringForm,
}

/// The rendering both `toString()` spellings share: [`Rendered::NoStringForm`]
/// is the one value without a string form (a byte array), so each spelling
/// maps it — to the type error or to null — while every other error, a
/// capacity refusal included, reaches the caller unchanged.
///
/// A container's display string is charged against the expression
/// allocation cap (ADR-0463) before it is returned, so a result larger
/// than the cap refuses instead of flowing on; scalar renderings are
/// bounded by their value and carry no charge.
fn render_text(graph: &ExecGraph<'_>, v: Option<&Value>) -> Result<Rendered> {
    let Some(v) = v else {
        return Ok(Rendered::Text(Value::Null));
    };
    match classify_value_text(v) {
        ValueText::Scalar(text) => Ok(Rendered::Text(Value::String(text))),
        // The container and graph-value vocabulary renders in display
        // form — a temporal nested in any of them at full precision
        // (ADR-0448) — so the vocabulary has one spelling.
        ValueText::Container => {
            let text = v.to_display_string();
            graph.charge_expression(relate_core::str_logical_bytes(&text))?;
            Ok(Rendered::Text(Value::String(text.into())))
        }
        ValueText::Null => Ok(Rendered::Text(Value::Null)),
        ValueText::Bytes => Ok(Rendered::NoStringForm),
    }
}

fn to_boolean_value(v: Option<&Value>) -> Result<Value> {
    match v {
        Some(Value::Bool(b)) => Ok(Value::Bool(*b)),
        // Neo4j's integer arm: zero is false, every other integer true
        // (`WITH toBoolean(sum(0)) …` never raises).
        Some(Value::Int(i)) => Ok(Value::Bool(*i != 0)),
        Some(Value::String(s)) if s.eq_ignore_ascii_case("true") => Ok(Value::Bool(true)),
        Some(Value::String(s)) if s.eq_ignore_ascii_case("false") => Ok(Value::Bool(false)),
        Some(Value::String(_)) | Some(Value::Null) | None => Ok(Value::Null),
        _ => Err(Error::ty("InvalidArgumentValue: toBoolean()")),
    }
}

/// Shared body of `toInteger()`/`toIntegerOrNull()` (ADR-0168, string rules
/// ADR-0175): floats go through [`float_to_i64`] and never fail; a
/// string goes through [`integer_from_string`] — Neo4j's `parseLong` →
/// exact-decimal → Cypher25-literal-fallback pipeline. An out-of-range
/// exact decimal is an `InvalidArgumentValue` error (ADR-0565), which the
/// `OrNull` variant maps to null; a non-numeric string (every NaN and
/// Infinity spelling included) is null.
fn to_integer_value(v: Option<&Value>) -> Result<Value> {
    Ok(match v {
        Some(Value::Int(i)) => Value::Int(*i),
        Some(Value::Float(f)) => Value::Int(float_to_i64(*f)),
        // Neo4j converts booleans to 1/0 (live 2026.10.1: toInteger(true)
        // is 1); the list projection already does the same for elements.
        Some(Value::Bool(b)) => Value::Int(i64::from(*b)),
        Some(Value::String(s)) => match integer_from_string(s) {
            Some(DecimalInteger::InRange(i)) => Value::Int(i),
            Some(DecimalInteger::OutOfRange) => {
                // Live Neo4j 2026.10.1 raises CypherTypeException here —
                // 22003 under the TypeError class (ADR-0565) — unlike the
                // integer-argument range sites, whose 22N03 is the
                // ArgumentError class.
                return Err(Error::invalid_argument_value(format!(
                    "toInteger() expected 'input' to be of type INTEGER \
                     and in the range {} to {} but found {}",
                    i64::MIN,
                    i64::MAX,
                    string::trim_java(s)
                )));
            }
            None => Value::Null,
        },
        Some(Value::Null) | None => Value::Null,
        _ => return Err(Error::invalid_argument_value("toInteger()")),
    })
}

/// Shared body of `toFloat()`/`toFloatOrNull()` (string rules ADR-0175):
/// convert an optional value to a float. A string goes through
/// [`float_from_string`] — Neo4j's `Double.parseDouble` + Cypher25-literal
/// pipeline. Parse failures and null return `Value::Null`; only a
/// non-convertible *type* errors, which the `OrNull` variant maps to null.
fn to_float_value(v: Option<&Value>) -> Result<Value> {
    Ok(match v {
        Some(Value::Float(f)) => Value::Float(*f),
        Some(Value::Int(i)) => Value::Float(*i as f64),
        Some(Value::String(s)) => float_from_string(s).map_or(Value::Null, Value::Float),
        Some(Value::Null) | None => Value::Null,
        _ => return Err(Error::ty("InvalidArgumentValue: toFloat()")),
    })
}

#[cfg(test)]
mod tests;
