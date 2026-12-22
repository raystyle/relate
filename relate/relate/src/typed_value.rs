//! The Query API v2 **typed-value** codec shared by every side of the
//! wire that speaks `{"$type": …, "_value": …}` envelopes (ADR-0743):
//! the one tag table — the payload shape each tag accepts and the
//! engine value it binds (ADR-0181 items 3–6) — behind the two
//! positional folds the wire's two directions need. The request fold
//! ([`typed_param_value`], ADR-0425) tolerates plain values beside
//! envelopes; the response-wire fold ([`typed_response_value`],
//! ADR-0181) requires an envelope at every position. A tag means the
//! same thing in both: a temporal binds a `TEMPORAL`, a `UUID` binds a
//! `UUID`, a `Vector` honors its `coordinatesType` — never a lossy
//! STRING or float list — and a malformed payload fails loudly naming
//! the tag.
//!
//! The pull path (`relate-load`) and the HTTP request fold
//! (`relate-http`) both route here; the push encoder stays push-local
//! (its refusal policies are push's own, ADR-0743's closing note).

use relate_core::temporal::{parse_stored_iso, TemporalKind};
use relate_core::{pack_decoded_values, uuid_parse, VectorCoordKind};
use relate_model::point::parse_ewkt;
use relate_model::value::parse_non_finite_float_text;
use serde_json::Value as Json;

use crate::{plain_param_value, Value};

/// Why one typed value could not be decoded — the ADR-0181 error
/// contract, one spelling for both folds (ADR-0743 item 6). The caller
/// that knows the position (the pull path's element id and property
/// key, the HTTP route's parameter name) wraps or prefixes it; the
/// decoder never sees either.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypedValueError {
    /// The `$type` tag has no engine value: `Unsupported` (the server
    /// could not serialize the value), `Node`/`Relationship`/`Path`
    /// (graph entities cannot be values), or an unknown tag. (`Base64`
    /// decodes to the byte array, ADR-0915; a malformed payload is
    /// [`Self::Malformed`].)
    Unsupported { tag: String },
    /// The tag is known but `_value` does not have the tag's payload
    /// shape.
    Malformed { tag: String, detail: String },
    /// No usable `$type` envelope where one was expected: a
    /// non-envelope position on the response wire (the request fold
    /// folds those plain), or — in both folds — an envelope-shaped
    /// object whose `$type` is not a JSON string.
    Untagged,
    /// The request fold's plain-leaf failure: the value was not an
    /// envelope, and the plain fold ([`plain_param_value`]) refused it.
    Plain(String),
}

impl std::fmt::Display for TypedValueError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TypedValueError::Unsupported { tag } => write!(f, "unsupported typed value {tag:?}"),
            TypedValueError::Malformed { tag, detail } => {
                write!(f, "malformed {tag} value: {detail}")
            }
            TypedValueError::Untagged => {
                write!(f, "untagged value where a $type-tagged value was expected")
            }
            TypedValueError::Plain(detail) => write!(f, "{detail}"),
        }
    }
}

impl std::error::Error for TypedValueError {}

impl TypedValueError {
    /// The malformed construction — the one spelling of the ADR-0181
    /// `Malformed` shape every decoder site and contract test builds
    /// (a second constructor is a second policy).
    pub fn malformed(tag: &str, detail: impl Into<String>) -> Self {
        TypedValueError::Malformed {
            tag: tag.to_string(),
            detail: detail.into(),
        }
    }

    /// The unsupported construction — the one spelling of the
    /// ADR-0181 `Unsupported` shape.
    pub fn unsupported(tag: &str) -> Self {
        TypedValueError::Unsupported {
            tag: tag.to_string(),
        }
    }
}

/// Decode one typed-request parameter value (ADR-0425's dialect,
/// ADR-0743's fidelity): a `{"$type","_value"}` envelope binds the
/// engine value its tag names; anything else folds plain — a plain
/// JSON value through [`plain_param_value`], an array or user map
/// recursively — so a mixed parameters object keeps working and an
/// envelope-shaped user **map** stays a map (an object is typed only
/// when its keys are exactly `$type` and `_value`).
///
/// ```
/// use relate::{typed_param_value, Temporal, Value};
///
/// // A Date parameter is a DATE, not its ISO string.
/// let d = typed_param_value(&serde_json::json!(
///     {"$type": "Date", "_value": "2024-01-01"})).unwrap();
/// assert!(matches!(&d, Value::Temporal(t) if matches!(&**t, Temporal::Date(_))), "{d:?}");
/// // A plain value beside it folds plain; a user map stays a map.
/// assert_eq!(
///     typed_param_value(&serde_json::json!(5)).unwrap(),
///     Value::Int(5)
/// );
/// assert!(matches!(
///     typed_param_value(&serde_json::json!({"$type": "Integer", "_value": "1", "x": 2}))
///         .unwrap(),
///     Value::Map(_)
/// ));
/// ```
pub fn typed_param_value(value: &Json) -> Result<Value, TypedValueError> {
    match value {
        Json::Array(items) => fold_list(items, typed_param_value),
        Json::Object(map) => match request_envelope(map)? {
            Some((tag, payload)) => tagged_value(tag, payload, typed_param_value),
            // ADR-0425's ambiguity rule: an object that is not exactly
            // `{$type, _value}` is a user map — folded element-wise
            // through the same pair, so a typed envelope nested inside
            // it still decodes.
            None => fold_map(map, typed_param_value),
        },
        // A plain leaf: the plain fold's decode, its error carried as
        // the `Plain` variant so the two folds share one error type.
        other => plain_param_value(other).map_err(TypedValueError::Plain),
    }
}

/// Decode one typed response-wire value (ADR-0181): every cell and
/// property value on the response wire is a `{"$type","_value"}`
/// envelope — a value without one is [`TypedValueError::Untagged`] (a
/// server that ignored the typed `Accept`), and an envelope missing
/// its `_value` is malformed. The pull path wraps the error with the
/// owning element id and property key.
///
/// ```
/// use relate::{typed_response_value, Value};
///
/// let v = typed_response_value(&serde_json::json!(
///     {"$type": "UUID", "_value": "550e8400-e29b-41d4-a716-446655440000"})).unwrap();
/// assert!(matches!(v, Value::Uuid(_)), "{v:?}");
/// assert!(typed_response_value(&serde_json::json!("2015-03-26")).is_err());
/// ```
pub fn typed_response_value(value: &Json) -> Result<Value, TypedValueError> {
    let object = value.as_object().ok_or(TypedValueError::Untagged)?;
    let tag = envelope_tag(object)?;
    let payload = object
        .get("_value")
        .ok_or_else(|| TypedValueError::malformed(tag, "missing \"_value\""))?;
    tagged_value(tag, payload, typed_response_value)
}

/// The request fold's envelope detection (ADR-0425's ambiguity rule):
/// exactly the keys `$type` (a string) and `_value` is the tagged
/// envelope; a non-string `$type` on that exact two-key shape is an
/// unusable envelope, refused as [`TypedValueError::Untagged`] (the
/// response fold's spelling for the same malformation), never a silent
/// user map. Any other object — a key missing, a third key, a
/// duplicate-shaped map — is a user map. The refusal rides the
/// `Result` channel, not optionality, so no lossy combinator can
/// swallow it back into the map path; the payload is read with the
/// same non-panicking `get` the sibling fold uses.
fn request_envelope(
    map: &serde_json::Map<String, Json>,
) -> Result<Option<(&str, &Json)>, TypedValueError> {
    // The shape gate: not the exact two-key envelope shape, or no
    // `$type` at all, is a user map — `get` reads, no panicking index.
    if map.len() != 2 || !map.contains_key("$type") {
        return Ok(None);
    }
    let Some(payload) = map.get("_value") else {
        return Ok(None);
    };
    // The tag rule is the one envelope invariant both folds share —
    // `envelope_tag` owns it (a non-string `$type` is the unusable
    // envelope, `Untagged`).
    Ok(Some((envelope_tag(map)?, payload)))
}

/// The envelope's `$type` tag — the module's one envelope invariant: a
/// missing or non-string `$type` is an unusable envelope, `Untagged`
/// (one spelling of the malformation for both folds).
fn envelope_tag(map: &serde_json::Map<String, Json>) -> Result<&str, TypedValueError> {
    map.get("$type")
        .and_then(Json::as_str)
        .ok_or(TypedValueError::Untagged)
}

/// One `$type`-tagged value as the engine value its tag names — the
/// one tag table (ADR-0181 items 3–6, ADR-0743). `List` and `Map`
/// containers recurse through the caller's positional fold, so the
/// request dialect tolerates plain elements where the response wire
/// requires envelopes, while every tag means the same thing in both.
fn tagged_value(
    tag: &str,
    payload: &Json,
    positional: fn(&Json) -> Result<Value, TypedValueError>,
) -> Result<Value, TypedValueError> {
    match tag {
        "Null" => payload
            .is_null()
            .then_some(Value::Null)
            .ok_or_else(|| TypedValueError::malformed(tag, "expected a JSON null \"_value\"")),
        "Boolean" => payload
            .as_bool()
            .map(Value::Bool)
            .ok_or_else(|| TypedValueError::malformed(tag, "expected a JSON boolean \"_value\"")),
        "Integer" => integer(tag, payload),
        "Float" => float(tag, payload),
        "String" => expect_str(tag, payload).map(|s| Value::String(s.into())),
        "Date" => temporal(tag, TemporalKind::Date, payload),
        "Time" => temporal(tag, TemporalKind::Time, payload),
        "LocalTime" => temporal(tag, TemporalKind::LocalTime, payload),
        "LocalDateTime" => temporal(tag, TemporalKind::LocalDateTime, payload),
        // The engine has one `datetime` kind; the tag split is the
        // wire's (ADR-0181 item 3).
        "OffsetDateTime" | "ZonedDateTime" => temporal(tag, TemporalKind::DateTime, payload),
        "Duration" => temporal(tag, TemporalKind::Duration, payload),
        "Point" => point(tag, payload),
        "UUID" => uuid(tag, payload),
        "Base64" => base64_bytes(tag, payload),
        "Vector" => vector(tag, payload),
        "List" => match payload {
            Json::Array(items) => fold_list(items, positional),
            _ => Err(TypedValueError::malformed(
                tag,
                "expected an array \"_value\"",
            )),
        },
        "Map" => match payload {
            Json::Object(entries) => fold_map(entries, positional),
            _ => Err(TypedValueError::malformed(
                tag,
                "expected an object \"_value\"",
            )),
        },
        // Every unrepresentable or unknown tag — the element tags
        // (`Node`/`Relationship`/`Path`), `Unsupported` (the server's own
        // refusal), or anything else — fails naming the tag: no silent STRING
        // fallback (LABS-186's rule).
        _ => Err(TypedValueError::unsupported(tag)),
    }
}

/// The one container-fold pair every container arm routes through — a
/// JSON array into a `List`, an object's entries into a `Map`, each
/// element through the caller's positional fold — so a plain container
/// and its enveloped twin bind the identical value (one policy, one
/// spelling; the `positional` parameter is the only difference the two
/// dialects have).
fn fold_list(
    items: &[Json],
    positional: fn(&Json) -> Result<Value, TypedValueError>,
) -> Result<Value, TypedValueError> {
    Ok(Value::List(
        items
            .iter()
            .map(positional)
            .collect::<Result<Vec<_>, TypedValueError>>()?
            .into(),
    ))
}

/// [`fold_list`]'s entry-wise twin for objects.
fn fold_map(
    entries: &serde_json::Map<String, Json>,
    positional: fn(&Json) -> Result<Value, TypedValueError>,
) -> Result<Value, TypedValueError> {
    Ok(Value::map(
        entries
            .iter()
            .map(|(k, v)| Ok((k.clone(), positional(v)?)))
            .collect::<Result<crate::ValueMap, TypedValueError>>()?,
    ))
}

/// `Integer._value` is a decimal JSON string parsed as `i64` (ADR-0181
/// item 4); a JSON number or any non-`i64` string is malformed.
fn integer(tag: &str, payload: &Json) -> Result<Value, TypedValueError> {
    let s = expect_str(tag, payload)?;
    s.parse::<i64>()
        .map(Value::Int)
        .map_err(|_| TypedValueError::malformed(tag, format!("{s:?} is not a decimal i64 string")))
}

/// `Float._value` is a JSON string (ADR-0181 item 4): the three
/// non-finite spellings every encoder emits — the one table
/// [`parse_non_finite_float_text`] owns, the same fact `float_text`
/// writes — then any string that parses to a finite `f64`. Anything
/// else — `str::parse`'s liberal aliases (`inf`, `INF`, `+Infinity`),
/// or a decimal that overflows to infinity (`1e999`) — is malformed
/// (ADR-0743 item 5): only the three spellings carry a non-finite
/// float.
fn float(tag: &str, payload: &Json) -> Result<Value, TypedValueError> {
    let s = expect_str(tag, payload)?;
    if let Some(f) = parse_non_finite_float_text(s) {
        return Ok(Value::Float(f));
    }
    match s.parse::<f64>() {
        Ok(f) if f.is_finite() => Ok(Value::Float(f)),
        _ => Err(TypedValueError::malformed(
            tag,
            format!(
                "{s:?} is not a finite float (only NaN, Infinity and -Infinity are the non-finite spellings)"
            ),
        )),
    }
}

/// The six temporal tags share one payload shape: an ISO-8601 string
/// fed to the engine's value-decode entry ([`parse_stored_iso`]) under
/// the ADR-0181 kind — the wire replays a value a peer engine accepted,
/// never re-applies the Cypher literal's acceptance gate (a `GMT+03:00`
/// zone id a peer renders decodes).
fn temporal(tag: &str, kind: TemporalKind, payload: &Json) -> Result<Value, TypedValueError> {
    let s = expect_str(tag, payload)?;
    parse_stored_iso(kind, s)
        .map(Value::temporal)
        .map_err(|e| TypedValueError::malformed(tag, format!("{s:?}: {e}")))
}

/// The EWKT point grammar of ADR-0181 item 5 — the one parser
/// [`parse_ewkt`] owns; this arm only wraps its detail in the table's
/// `malformed` shape.
fn point(tag: &str, payload: &Json) -> Result<Value, TypedValueError> {
    let s = expect_str(tag, payload)?;
    parse_ewkt(s)
        .map(Value::point)
        .map_err(|detail| TypedValueError::malformed(tag, detail.to_string()))
}

/// `UUID._value` is the canonical hyphenated string; `None` from
/// [`uuid_parse`] is malformed (ADR-0181 item 3).
fn uuid(tag: &str, payload: &Json) -> Result<Value, TypedValueError> {
    let s = expect_str(tag, payload)?;
    uuid_parse(s).map(Value::Uuid).ok_or_else(|| {
        TypedValueError::malformed(tag, format!("{s:?} is not a canonical hyphenated UUID"))
    })
}

/// `Base64._value` is standard padded base64 of a byte array (ADR-0915);
/// anything else — a missing pad, a character outside the alphabet — is
/// malformed.
fn base64_bytes(tag: &str, payload: &Json) -> Result<Value, TypedValueError> {
    let s = expect_str(tag, payload)?;
    relate_model::bytes_from_base64(s)
        .map(|b| Value::Bytes(b.into()))
        .ok_or_else(|| TypedValueError::malformed(tag, format!("{s:?} is not standard base64")))
}

/// `Vector._value` is `{"coordinatesType": …, "coordinates": […]}`
/// (ADR-0181 item 6): the kind resolves through the wire's six names
/// ([`VectorCoordKind::from_query_api_name`], the inverse of the
/// mapping every encoder consults — a wider alias or a kind with no
/// wire name is not a wire payload), each string coordinate parses as
/// the declared kind, and the validated coordinates land in the family
/// buffer through the one canonical constructor — the ADR-0706
/// decode-side packing policy, so an out-of-kind-range integer fails
/// here instead of surviving to a later encode.
fn vector(tag: &str, payload: &Json) -> Result<Value, TypedValueError> {
    let object = payload
        .as_object()
        .ok_or_else(|| TypedValueError::malformed(tag, "expected an object \"_value\""))?;
    let kind = object
        .get("coordinatesType")
        .and_then(Json::as_str)
        .ok_or_else(|| TypedValueError::malformed(tag, "missing string \"coordinatesType\""))?;
    let coord = VectorCoordKind::from_query_api_name(kind).ok_or_else(|| {
        TypedValueError::malformed(tag, format!("unknown coordinatesType {kind:?}"))
    })?;
    let coordinates = object
        .get("coordinates")
        .and_then(Json::as_array)
        .ok_or_else(|| TypedValueError::malformed(tag, "missing array \"coordinates\""))?;
    let mut values = Vec::with_capacity(coordinates.len());
    for token in coordinates {
        let s = token.as_str().ok_or_else(|| {
            TypedValueError::malformed(tag, "coordinates entries must be strings")
        })?;
        let value = if coord.is_integer() {
            Value::Int(s.parse().map_err(|_| {
                TypedValueError::malformed(
                    tag,
                    format!("{s:?} is not an i64 for coordinatesType {kind:?}"),
                )
            })?)
        } else {
            Value::Float(s.parse().map_err(|_| {
                TypedValueError::malformed(
                    tag,
                    format!("{s:?} is not an f64 for coordinatesType {kind:?}"),
                )
            })?)
        };
        values.push(value);
    }
    let coords = pack_decoded_values(coord, &values)
        .map_err(|reason| TypedValueError::malformed(tag, reason))?;
    Ok(Value::vector(coord, coords))
}

fn expect_str<'a>(tag: &str, payload: &'a Json) -> Result<&'a str, TypedValueError> {
    payload
        .as_str()
        .ok_or_else(|| TypedValueError::malformed(tag, "expected a JSON string \"_value\""))
}

#[cfg(test)]
mod tests;
