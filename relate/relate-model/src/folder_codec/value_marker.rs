//! The store's value-encoding markers (ADR-0127, ADR-0735, ADR-0747) and
//! the property codec each decodes with: the one table the storage
//! layer stamps and gates by, and a folder codec whose files carry the
//! engine's tagged property values decodes by
//! ([`super::DecodeInput::value_encoding`]).

/// The version an absent marker means, and the oldest a host loads.
pub const ABSENT: u64 = 1;
/// Encodings 2 and 3 before ADR-0735: the element-wise vector spelling;
/// readable, rewritten at the next checkpoint.
pub const PRE_PACKED_VERSION: u64 = 2;
pub const PRE_PACKED_ONTOLOGY_VERSION: u64 = 3;
/// What a host writes while the snapshot carries no ontology document: a
/// vector stored as its packed buffer (ADR-0735).
pub const CURRENT_VERSION: u64 = 4;
/// What a host writes when the snapshot carries the inline `ontology`
/// document (ADR-0120 §6): [`CURRENT_VERSION`] plus that field.
pub const ONTOLOGY_VERSION: u64 = 5;
/// What a host writes when the checkpoint's property content crossed a
/// UUID (ADR-0747): the v2 property codec plus the `uuid` tag. An older
/// binary meeting that tag would silently decode a user MAP (the
/// unknown-`__type` fallback), so the marker refuses it closed at the
/// gate instead — the same tripwire ADR-0120 gave the ontology field. It
/// outranks the ontology dimension: a UUID-bearing checkpoint stamps it
/// whether or not it carries an ontology. The marker lands as 6: ADR-0735
/// claimed 4 and 5 for the packed-vector pair between this decision's
/// acceptance and its implementation.
pub const UUID_VERSION: u64 = 6;
/// What a host writes when the checkpoint's property content crossed a
/// byte array (ADR-0915): the v2 property codec plus the `bytes` tag, for
/// the same reason [`UUID_VERSION`] exists — an older binary would decode
/// the tag as a user MAP, so the marker refuses it at the gate. It
/// outranks the uuid and ontology dimensions (a checkpoint holding bytes
/// stamps it whatever else it carries), and a binary that reads it also
/// reads `uuid`. Content without a byte array keeps its present marker,
/// so a store that never stores bytes stays readable by every older
/// binary.
pub const BYTES_VERSION: u64 = 7;

/// Which property codec decodes a marker (ADR-0747).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropertyCodec {
    Legacy,
    V2,
}

/// The marker vocabulary and its codec, declared once: a marker a new
/// format decision adds is stamped, classified and given a codec from
/// this one table — never a numeric range re-derived at a call site.
const MARKERS: &[(u64, PropertyCodec)] = &[
    (ABSENT, PropertyCodec::Legacy),
    (PRE_PACKED_VERSION, PropertyCodec::V2),
    (PRE_PACKED_ONTOLOGY_VERSION, PropertyCodec::V2),
    (CURRENT_VERSION, PropertyCodec::V2),
    (ONTOLOGY_VERSION, PropertyCodec::V2),
    (UUID_VERSION, PropertyCodec::V2),
    (BYTES_VERSION, PropertyCodec::V2),
];

/// The property codec `marker` decodes with; `None` is a marker no codec
/// decodes.
pub fn property_codec(marker: u64) -> Option<PropertyCodec> {
    MARKERS
        .iter()
        .find(|(known, _)| *known == marker)
        .map(|(_, codec)| *codec)
}

/// Why a property map's tagged JSON entries did not decode under a
/// marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PropsDecodeError {
    /// No property codec decodes the marker.
    UnknownMarker,
    /// An entry is not a value the marker's codec reads.
    Invalid(crate::serde_value::Error),
}

impl std::fmt::Display for PropsDecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownMarker => f.write_str("unsupported graph value encoding"),
            Self::Invalid(error) => write!(f, "invalid graph property {error}"),
        }
    }
}

impl std::error::Error for PropsDecodeError {}

/// A property map's tagged JSON entries decoded by the property codec
/// `marker` names — the one decoder selection every reader of the
/// engine's tagged values shares.
pub fn decode_props<'a>(
    entries: impl IntoIterator<Item = (&'a String, &'a serde_json::Value)>,
    marker: u64,
) -> Result<indexmap::IndexMap<String, crate::CypherValue>, PropsDecodeError> {
    match property_codec(marker) {
        Some(PropertyCodec::Legacy) => {
            crate::serde_value::try_json_entries_to_props_legacy(entries)
        }
        Some(PropertyCodec::V2) => crate::serde_value::try_json_entries_to_props_v2(entries),
        None => return Err(PropsDecodeError::UnknownMarker),
    }
    .map_err(PropsDecodeError::Invalid)
}
