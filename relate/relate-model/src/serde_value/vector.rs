//! A vector's v2 JSON: encode in either spelling (ADR-0735), decode both.
//! The vector form is the one place the packed buffer and the element list
//! are told apart, so a vector-format change touches only this module.

use serde_json::{Map as JsonMap, Value as JsonValue};

use super::decode::{array, field, invalid, keys, number_token, string, NumberToken};
use super::encode::{encode_error, finite_number};
use super::{DecodeError, EncodeError};
use crate::value::{CypherValue, VectorCoordKind};
use crate::vector::coords::{Coord, VectorCoords};
use crate::vector::durable::{decode_durable, DurableError};

/// How a vector is spelled in the v2 JSON (ADR-0735). The element list is
/// the interchange spelling (Arrow, typed exports, `Serialize`); the packed
/// buffer is the storage spelling [`super::props_to_json`] writes. Decoders read
/// both.
#[derive(Clone, Copy)]
pub(super) enum VectorForm {
    Elements,
    Packed,
}

/// The vector's JSON object in the requested spelling. One verdict for both
/// spellings: a vector that violates the canonical invariant (ADR-0706:
/// family/kind pairing, widths, precision, finiteness, `dim == len`) never
/// persists, whichever form is written.
pub(super) fn encode(
    coord: VectorCoordKind,
    coords: &VectorCoords,
    path: &str,
    form: VectorForm,
) -> Result<JsonValue, EncodeError> {
    coords
        .invariant_violation(coord)
        .map_err(|message| encode_error(path, message))?;
    // The envelope (`__type`, `coord`, `dim`) is spelled once; each form
    // adds only its payload keys.
    let mut object = JsonMap::new();
    object.insert("__type".into(), "vector".into());
    object.insert("coord".into(), coord.canonical_name().into());
    object.insert("dim".into(), coords.len().into());
    match form {
        VectorForm::Packed => {
            let (family, bytes) = coords.to_durable();
            object.insert("fam".into(), family.into());
            object.insert("b".into(), bytes.into());
        }
        VectorForm::Elements => {
            let values_path = format!("{path}.values");
            let encoded = coords
                .iter()
                .map(|c| match c {
                    Coord::I(n) => Ok(JsonValue::Number(n.into())),
                    Coord::F(f) => finite_number(f, &values_path),
                })
                .collect::<Result<Vec<_>, _>>()?;
            object.insert("values".into(), JsonValue::Array(encoded));
        }
    }
    Ok(JsonValue::Object(object))
}

/// A tagged vector: the packed buffer (`fam` + `b`, ADR-0735) or the
/// element list (`values`), exclusive. Each spelling is its own decoder so
/// its field rules and error attribution read in one place.
pub(super) fn decode(
    obj: &JsonMap<String, JsonValue>,
    path: &str,
) -> Result<CypherValue, DecodeError> {
    keys(obj, &["__type", "coord", "dim", "values", "fam", "b"], path)?;
    let coord_path = format!("{path}.coord");
    let coord =
        VectorCoordKind::from_canonical_name(string(field(obj, "coord", path)?, &coord_path)?)
            .ok_or_else(|| invalid(&coord_path, "unknown vector coordinate type"))?;
    let dim_path = format!("{path}.dim");
    let dim = usize::try_from(
        field(obj, "dim", path)?
            .as_u64()
            .ok_or_else(|| invalid(&dim_path, "expected nonnegative integer dimension"))?,
    )
    .map_err(|_| invalid(&dim_path, "dimension exceeds usize range"))?;
    let packed = obj.contains_key("b") || obj.contains_key("fam");
    if packed && obj.contains_key("values") {
        return Err(invalid(
            path,
            "vector carries both values and a packed buffer",
        ));
    }
    let coords = if packed {
        decode_packed_vector(obj, coord, dim, path)?
    } else {
        decode_element_vector(obj, coord, dim, path)?
    };
    Ok(CypherValue::vector(coord, coords))
}

/// The packed buffer: family tag and base64 bytes, decoded and checked once
/// by the model's codec. The error names the field that is wrong — the
/// family tag, the dimension (as the element path blames it), or the buffer.
fn decode_packed_vector(
    obj: &JsonMap<String, JsonValue>,
    coord: VectorCoordKind,
    dim: usize,
    path: &str,
) -> Result<VectorCoords, DecodeError> {
    let family_path = format!("{path}.fam");
    let family = string(field(obj, "fam", path)?, &family_path)?;
    let bytes_path = format!("{path}.b");
    let bytes = string(field(obj, "b", path)?, &bytes_path)?;
    decode_durable(coord, family, dim, bytes).map_err(|e| {
        let field = match e {
            DurableError::UnknownFamily(_)
            | DurableError::ReservedFamily(_)
            | DurableError::FamilyMismatch { .. } => family_path.clone(),
            DurableError::Length { .. } => format!("{path}.dim"),
            DurableError::NotBase64(_) | DurableError::Invalid(_) => bytes_path.clone(),
        };
        invalid(&field, e.to_string())
    })
}

/// The element list. The decode-side classification (fail-closed with this
/// codec's own error detail) lands in the ONE family-selection policy
/// (ADR-0706's `VectorCoords::from_coords`). An integer JSON number under a
/// float kind decodes into the `Int` family — the very shape the encoder
/// writes for one, so a checkpoint round-trips; its equality with the float
/// spelling is the exact numeric rule.
fn decode_element_vector(
    obj: &JsonMap<String, JsonValue>,
    coord: VectorCoordKind,
    dim: usize,
    path: &str,
) -> Result<VectorCoords, DecodeError> {
    let values_path = format!("{path}.values");
    let items = array(field(obj, "values", path)?, &values_path)?;
    if dim != items.len() {
        return Err(invalid(
            &format!("{path}.dim"),
            "dimension does not match values length",
        ));
    }
    // One loop for every kind: each item becomes a coordinate token and the
    // ONE per-coordinate rule (`Coord::conforms_to`) judges it, naming the
    // element's path.
    let mut tokens = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let at = format!("{values_path}[{i}]");
        // The integer-vs-float spelling is decode's one number
        // classification, shared with its Number arm.
        let token = match number_token(item, &at)? {
            NumberToken::Int(n) => Coord::I(n),
            NumberToken::Float(f) => Coord::F(f),
        };
        token
            .conforms_to(coord)
            .map_err(|message| invalid(&at, message))?;
        tokens.push(token);
    }
    VectorCoords::from_coords(coord, tokens.into_iter())
        .ok_or_else(|| invalid(&values_path, "coordinates mix integer and float families"))
}
