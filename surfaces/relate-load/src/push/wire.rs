//! The push side of the typed wire (ADR-0401 §2) — the one owner of the
//! row's wire contract: the `{"$type": …, "_value": …}` parameter
//! envelopes the Query API's typed request media type carries (the exact
//! inverse of [`relate::typed_response_value`] — the facade's one tag
//! table, ADR-0743), the request dialect
//! each tag gates ([`TypedRequestVersion`]), the row-map field names the
//! statements read ([`wire_field`], [`PROPS_FIELD`]), and the row body
//! builder ([`write_row`]) — plus Cypher identifier quoting for the
//! entity names interpolated into statement text (labels, types, property
//! keys are identifiers, never values).

use std::collections::BTreeMap;

use relate::{Temporal, Value};
use relate_core::temporal::zone_region;
use relate_core::{PointValue, VectorCoordKind};
use relate_model::identifier::quote_identifier_always;
use relate_model::value::float_text;
use relate_model::Coord;
use serde_json::Value as Json;

use super::plan::{IdentityField, PlanRow};
use crate::http::{TYPED_MEDIA_V1_0, TYPED_MEDIA_V1_1, TYPED_MEDIA_V1_2};
use crate::LoadError;

/// The typed Query API v2 **request** dialect version (ADR-0401 §2):
/// the typed-JSON request family is versioned, and a server answers
/// HTTP 415 to every version newer than itself — the `Vector` envelope
/// arrives with `.v1.1` (Neo4j 2025.11) and `UUID` with `.v1.2` (Neo4j
/// 2026.07), so a 2026.04 server, which accepts `.v1.0` and `.v1.1`,
/// rejects the `.v1.2` request outright, and 5.26 accepts no typed
/// request at all.
///
/// The push client therefore sends each batch at the **lowest version
/// that carries the batch's values** — folded out of the values by the
/// encoder itself ([`encode_value`] returns each value's version beside
/// its envelope, gated by the tag it builds): a batch of base types
/// travels as `.v1.0` and reaches every server that can read typed
/// requests, and a batch the server cannot read fails loudly naming the
/// dialect it needed ([`TypedRequestVersion::rejection_hint`]).
///
/// A version's facts — its media type, the tag that gates it above the
/// base dialect, and the release that added the gate — all derive from
/// the encoder's own gate table ([`WireTag::gate`]), so a version's
/// facts are stated once and tag→dialect and dialect→tag are one table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum TypedRequestVersion {
    /// The base typed dialect — every envelope tag except `Vector` and
    /// `UUID`.
    V1_0,
    /// Adds the `Vector` envelope (Neo4j 2025.11).
    V1_1,
    /// Adds the `UUID` envelope (Neo4j 2026.07).
    V1_2,
}

/// What gates one version above the base — `Base` for the base dialect
/// itself (the lowest there is), the gating tag and its release for a
/// versioned one. Structural: the "lowest dialect there is" sentence can
/// only be composed for the variant that **is** the base, never inferred
/// from a gate lookup coming back empty.
enum VersionGate {
    Base,
    Gated {
        tag: &'static str,
        release: &'static str,
    },
}

impl TypedRequestVersion {
    /// The version's gate — the one tag in the generated vocabulary
    /// whose gate row is this version, with the release that added it.
    /// A gated version is a gate row by construction (the vocabulary is
    /// generated from the one table), so the lookup cannot miss.
    fn gate(self) -> VersionGate {
        match self {
            TypedRequestVersion::V1_0 => VersionGate::Base,
            version => {
                let (tag, release) = WireTag::ALL
                    .iter()
                    .find_map(|tag| {
                        tag.gate()
                            .filter(|(gated, _)| *gated == version)
                            .map(|(_, release)| (tag.as_str(), release))
                    })
                    .expect("a gated version is a gate row in the generated vocabulary");
                VersionGate::Gated { tag, release }
            }
        }
    }

    /// The request `Content-Type` media-type spelling (the transport's
    /// one spelling of each, in `crate::http`).
    pub(crate) fn media_type(self) -> &'static str {
        match self {
            TypedRequestVersion::V1_0 => TYPED_MEDIA_V1_0,
            TypedRequestVersion::V1_1 => TYPED_MEDIA_V1_1,
            TypedRequestVersion::V1_2 => TYPED_MEDIA_V1_2,
        }
    }

    /// What an HTTP 415 on this version means, for the push error: the
    /// version is value-derived, so the batch provably carries the tag
    /// that gates it — a v1.0 rejection is a server that accepts no
    /// typed request at all, a v1.1/v1.2 rejection is a server that
    /// predates the tag this batch's values need.
    pub(crate) fn rejection_hint(self) -> String {
        match self.gate() {
            VersionGate::Base => "the base typed dialect is the lowest there is, so this server accepts no typed Query API requests at all; push needs a server that reads typed-JSON parameters".to_string(),
            VersionGate::Gated { tag, release } => format!(
                "this batch carries {tag} values, which need the {} typed dialect (added in {release}); the server either predates it or accepts no typed requests at all",
                self.media_type()
            ),
        }
    }
}

// The one wire-tag vocabulary: every tag's wire name and dialect gate,
// one entry per tag. The one macro generates the `WireTag` enum, its
// `ALL` listing, the exhaustive name binding, and the exhaustive gate
// binding from this single table, so a new tag is one entry and cannot
// be omitted from any of the four (the `notification_vocabulary!`
// shape, relate-model's notification wire).
macro_rules! wire_tag_vocabulary {
    ($( $tag:ident => $name:literal, $gate:expr $(,)? )*) => {
        /// The closed vocabulary of wire type tags (the ADR-0181 table
        /// the pull decoder matches as strings) — generated from the
        /// one table above: a misspelled tag cannot compile, and the
        /// string spelling lives in one place.
        #[derive(Clone, Copy)]
        enum WireTag {
            $($tag,)*
        }

        impl WireTag {
            /// Every tag, in vocabulary order — generated, so the
            /// request dialect's reverse gate lookup walks a listing
            /// the compiler keeps complete.
            const ALL: [WireTag; [$(WireTag::$tag),*].len()] = [$(WireTag::$tag),*];

            fn as_str(self) -> &'static str {
                match self {
                    $(WireTag::$tag => $name,)*
                }
            }

            /// The dialect this tag gates above the base, with the
            /// Neo4j release that added it — `None` for every
            /// base-dialect tag. The one place a tag's dialect facts
            /// are stated: the encoder's census
            /// ([`required_version`]) and the request dialect's gate
            /// lookup ([`TypedRequestVersion::gate`]) both derive from
            /// this table, so tag→dialect and dialect→tag can never
            /// disagree.
            fn gate(self) -> Option<(TypedRequestVersion, &'static str)> {
                match self {
                    $(WireTag::$tag => $gate,)*
                }
            }
        }
    };
}

wire_tag_vocabulary! {
    Null => "Null", None,
    Boolean => "Boolean", None,
    Integer => "Integer", None,
    Float => "Float", None,
    String => "String", None,
    List => "List", None,
    Map => "Map", None,
    Point => "Point", None,
    Uuid => "UUID", Some((TypedRequestVersion::V1_2, "Neo4j 2026.07")),
    Base64 => "Base64", None,
    Vector => "Vector", Some((TypedRequestVersion::V1_1, "Neo4j 2025.11")),
    Date => "Date", None,
    LocalTime => "LocalTime", None,
    Time => "Time", None,
    LocalDateTime => "LocalDateTime", None,
    ZonedDateTime => "ZonedDateTime", None,
    OffsetDateTime => "OffsetDateTime", None,
    Duration => "Duration", None,
}

impl WireTag {
    /// The typed request dialect the tag needs — the encoder's census,
    /// derived from the gate table.
    fn required_version(self) -> TypedRequestVersion {
        self.gate()
            .map_or(TypedRequestVersion::V1_0, |(version, _)| version)
    }
}

/// The typed-envelope wrapper — the one spelling of the
/// `{"$type": …, "_value": …}` shape this module owns, for both the
/// engine-value path ([`encode_value`]) and the raw-JSON path
/// ([`envelope_rows`]).
fn envelope(tag: WireTag, payload: Json) -> Json {
    serde_json::json!({
        "$type": tag.as_str(),
        "_value": payload,
    })
}

/// A batch of encoded write rows as the rows parameter the Query API
/// expects — **with the request dialect the batch needs**: the rows
/// travel as a `List` envelope whose elements are `Map` envelopes
/// (containers are enveloped too — verified on Aura: a plain JSON array
/// of envelope objects answers 400, the enveloped form 202), and the
/// container's version fold rides the same walk through [`folded`], so
/// the batch's dialect is the envelope's own fact, never re-derived by
/// the sender.
pub(crate) fn envelope_rows(
    rows: impl IntoIterator<Item = (Json, TypedRequestVersion)>,
) -> (Json, TypedRequestVersion) {
    folded(
        WireTag::List,
        Json::Array,
        rows.into_iter()
            .map(|(row, version)| (envelope(WireTag::Map, row), version)),
    )
}

/// The VECTOR coordinates' scalar-decimal spelling (ADR-0181 item 6:
/// every coordinate is a decimal string in the declared kind) —
/// [`Coord::text`], the one canonical rendering, with the one refusal
/// ahead of it: the server answers a non-finite coordinate with 22NBG
/// `Invalid vector coordinates` (verified against 2026.10), so it fails
/// here, before the request, like every other unrepresentable value.
fn decimal_string(c: &Coord) -> Result<String, LoadError> {
    match c {
        Coord::F(f) if !f.is_finite() => Err(LoadError::Push(
            "a VECTOR coordinate that is not finite (the Query API rejects NaN and infinite coordinates)"
                .to_string(),
        )),
        _ => Ok(c.text()),
    }
}

/// Encode one engine value as a typed Query API parameter envelope,
/// **with the request dialect the value's tag needs** — the pair
/// [`write_row`] folds into a batch's version, so the census cannot
/// drift from the encoding (the tag that goes on the wire is the same
/// fact that gates the dialect). The inverse of the ADR-0181 tag table:
/// every tag the pull decodes re-encodes to the same tag, so a pushed
/// value keeps its Cypher type on the remote. A value with no parameter
/// representation — an element in property position, or a byte array
/// (statement-scoped, ADR-0327) — fails loudly; there is no silent
/// STRING fallback (LABS-186's rule, mirrored).
pub(crate) fn encode_value(value: &Value) -> Result<(Json, TypedRequestVersion), LoadError> {
    match value {
        Value::Null => Ok(tagged(WireTag::Null, Json::Null)),
        Value::Bool(b) => Ok(tagged(WireTag::Boolean, Json::Bool(*b))),
        Value::Int(i) => Ok(tagged(WireTag::Integer, Json::String(i.to_string()))),
        Value::Float(f) => Ok(tagged(WireTag::Float, Json::String(float_text(*f)))),
        Value::String(s) => Ok(tagged(WireTag::String, Json::String(s.to_string()))),
        Value::List(items) => {
            // A container carries its elements' requirement: a
            // LIST<UUID> raises the whole batch's version.
            let children = items
                .iter()
                .map(encode_value)
                .collect::<Result<Vec<_>, LoadError>>()?;
            Ok(folded(WireTag::List, Json::Array, children))
        }
        Value::Map(entries) => encode_map(entries.iter(), "map entry"),
        Value::Temporal(t) => Ok(tagged(temporal_tag(t), Json::String(t.iso_string()))),
        Value::Point(p) => Ok(tagged(WireTag::Point, Json::String(point_ewkt(p)))),
        Value::Uuid(u) => Ok(tagged(
            WireTag::Uuid,
            Json::String(relate::uuid_hyphenated(*u)),
        )),
        Value::Vector { coord, coords } => {
            // The packed read (ADR-0706): each coordinate's decimal
            // string, through the one canonical `Coord::text` spelling.
            let coordinates: Vec<Json> = coords
                .iter()
                .map(|c| decimal_string(&c).map(Json::String))
                .collect::<Result<_, _>>()?;
            Ok(tagged(
                WireTag::Vector,
                serde_json::json!({
                    "coordinatesType": query_api_coordinates_type(*coord)?,
                    "coordinates": coordinates,
                }),
            ))
        }
        // Standard padded base64 under the `Base64` tag (ADR-0915).
        Value::Bytes(b) => Ok(tagged(
            WireTag::Base64,
            Json::String(relate::bytes_to_base64(b)),
        )),
        Value::Node(_) | Value::Relationship(_) | Value::Path(_) => Err(LoadError::Push(format!(
            "a graph element in property position (a {:?})",
            value_kind(value)
        ))),
    }
}

/// One encoded container paired with its folded dialect — the one
/// statement of the container rule (a value's dialect is its own tag's
/// version maxed with its children's), fed the encoded children as
/// `(part, version)` pairs so no arm keeps a second Vec beside the
/// payload: the parts become the payload through `wrap`, the versions
/// become the fold. The List arm, [`encode_map`], and the rows
/// parameter ([`envelope_rows`]) all state it through this one shape.
fn folded<T>(
    tag: WireTag,
    wrap: impl FnOnce(Vec<T>) -> Json,
    children: impl IntoIterator<Item = (T, TypedRequestVersion)>,
) -> (Json, TypedRequestVersion) {
    let mut parts: Vec<T> = Vec::new();
    // The fold rides the same loop as the parts — no second collection
    // kept beside the payload purely to feed it.
    let mut version = tag.required_version();
    for (part, child_version) in children {
        parts.push(part);
        version = version.max(child_version);
    }
    (envelope(tag, wrap(parts)), version)
}

/// One encoded leaf envelope paired with its tag's dialect — the shape
/// every leaf arm of [`encode_value`] returns, so the tag is stated
/// once and both of its facts (the wire name, the dialect) derive from
/// it; containers state theirs through [`folded`].
fn tagged(tag: WireTag, payload: Json) -> (Json, TypedRequestVersion) {
    (envelope(tag, payload), tag.required_version())
}

/// Encode a map's entries as one finished `Map` envelope with the
/// dialect its values need — the one per-entry policy both the `Map`
/// value arm of [`encode_value`] and the property-map path
/// ([`encode_props`]) consult, so the container envelope and its version
/// fold are stated once. The failing entry's key rides the error,
/// labeled by `context`.
fn encode_map<'a>(
    entries: impl Iterator<Item = (&'a String, &'a Value)>,
    context: &str,
) -> Result<(Json, TypedRequestVersion), LoadError> {
    let children = entries
        .map(|(key, value)| {
            encode_value(value)
                .map(|(json, version)| ((key.clone(), json), version))
                .map_err(|e| e.with_context(&format!("{context} {key:?}: ")))
        })
        .collect::<Result<Vec<_>, LoadError>>()?;
    Ok(folded(
        WireTag::Map,
        |entries| Json::Object(entries.into_iter().collect()),
        children,
    ))
}

/// Encode a property map as one `Map` envelope of typed envelopes,
/// failing with the offending property's key in the message — with the
/// dialect the map's values need, folded by the same walk.
pub(crate) fn encode_props(
    props: &BTreeMap<String, Value>,
) -> Result<(Json, TypedRequestVersion), LoadError> {
    encode_map(props.iter(), "property")
}

/// The row-map field name the wire carries one identity under — the one
/// spelling both the row body builder ([`write_row`]) and the write
/// statements' `row.<field>` reads
/// ([`rel_statement`](super::statement::rel_statement)) consult, so the
/// statement side and the row side of the contract cannot drift.
pub(crate) fn wire_field(field: IdentityField) -> &'static str {
    match field {
        IdentityField::Key => "key",
        IdentityField::Start => "start",
        IdentityField::End => "end",
    }
}

/// The row field the write statements' `SET … row.props` reads — the
/// fourth name of the row's wire contract beside [`wire_field`]'s three,
/// spelled once for the row body builder ([`write_row`]) and the update
/// policy's SET item
/// ([`UpdatePolicy::set_item`](super::policy::UpdatePolicy::set_item)).
pub(crate) const PROPS_FIELD: &str = "props";

/// The parameter name the batched statements unwind the row list by —
/// `UNWIND $rows AS row` — the parameters map's one key, spelled once
/// for the statement builders
/// ([`rel_statement`](super::statement::rel_statement) and the node
/// forms) and the batch parameter insert
/// ([`send_one_batch`](super::execute)).
pub(crate) const ROWS_PARAM: &str = "rows";

/// The parameter row one applying planned row becomes (ADR-0401 §2): every
/// value a typed parameter envelope; keys, endpoints, and the payload in
/// the maps the statement reads. `name` is the entity's display name,
/// carried into encoding errors.
///
/// Returns the row body **and the typed request dialect version it needs**
/// — the max over exactly the maps encoded here, folded in the same walk
/// so the two cannot drift: a batch is sent at the lowest version that
/// carries its rows' values, so a server that predates a version-gated
/// tag (VECTOR: v1.1, Neo4j 2025.11; UUID: v1.2, 2026.07) rejects only
/// the batches that carry it. The field names derive from the identity
/// ([`wire_field`], [`PROPS_FIELD`]) — the one spelling the statements
/// that read the row share.
pub(crate) fn write_row(
    name: &str,
    row: &PlanRow,
) -> Result<(Json, TypedRequestVersion), LoadError> {
    // Every container in a typed request body is itself an envelope: the
    // row's inner maps (key, props, start, end) travel as `Map` envelopes,
    // their values as typed envelopes (verified on Aura — a plain JSON
    // object nested in the typed structure reads as a typed value whose
    // `$type` is null: "Type null is not supported").
    let enc = |props: &BTreeMap<String, Value>| {
        encode_props(props).map_err(|e| e.with_context(&format!("entity {name}: ")))
    };
    let mut body = serde_json::Map::new();
    let mut version = TypedRequestVersion::V1_0;
    // Each map the row's shape carries is a field the statement reads:
    // the endpoints of a rel, then the merge key (a keyed node, or the
    // keyed mode's resolved rel key — the only shapes reading row.key).
    // The version folds the same maps in the same order they encode.
    for identity in IdentityField::ALL {
        if let Some(map) = row.identity_map(identity) {
            let (encoded, map_version) = enc(map)?;
            body.insert(wire_field(identity).into(), encoded);
            version = version.max(map_version);
        }
    }
    let (props, props_version) = enc(row.props())?;
    body.insert(PROPS_FIELD.into(), props);
    version = version.max(props_version);
    Ok((Json::Object(body), version))
}

/// The push-side `coordinatesType` spelling: the shared
/// [`VectorCoordKind::query_api_name`] mapping (ADR-0181 item 6's six
/// names — not the engine's canonical coordinate names, which the server
/// answers with 400 `Type INTEGER is not supported.`; verified against
/// 2026.10, only `FLOAT32` agrees in both vocabularies), with the
/// push-specific refusal for the kinds with no wire name: a vector
/// carrying them fails loudly here instead of 400ing on the server.
fn query_api_coordinates_type(kind: VectorCoordKind) -> Result<&'static str, LoadError> {
    kind.query_api_name().ok_or_else(|| {
        LoadError::Push(format!(
            "a VECTOR with {} coordinates (the Query API has no {} coordinatesType)",
            kind.canonical_name(),
            kind.canonical_name()
        ))
    })
}

/// The temporal tag for one engine temporal (the ADR-0181 table's inverse):
/// a named-zone `DATETIME` is `ZonedDateTime`, a fixed-offset one
/// `OffsetDateTime` — both decode back into the engine's one `datetime`
/// kind. The named/offset split is [`zone_region`], the one classification
/// the renderer's bracket rule and Bolt's DateTime vs DateTimeZoneId
/// struct choice already consult (ADR-0325): only a named-zone id — an
/// IANA region or a `UTC`/`GMT`-prefixed zone — renders — and therefore
/// travels — bracketed. Every other zone spelling (`none`, `Z`, a numeric
/// offset) renders offset-only and must travel as `OffsetDateTime`,
/// mirroring the server's own emission — its typed response for
/// `RETURN datetime()` (a `Z` zone) is `OffsetDateTime …Z` (verified
/// against 2026.10: `ZonedDateTime` with an offset-only `_value` answers
/// HTTP 400).
fn temporal_tag(t: &Temporal) -> WireTag {
    match t {
        Temporal::Date(_) | Temporal::CivilDate { .. } => WireTag::Date,
        Temporal::LocalTime(_) => WireTag::LocalTime,
        Temporal::Time { .. } => WireTag::Time,
        Temporal::LocalDateTime(_) | Temporal::CivilDateTime { .. } => WireTag::LocalDateTime,
        Temporal::DateTime { zone, .. } => zoned_tag(zone.as_deref()),
        Temporal::CivilZoned(fields) => zoned_tag(fields.zone.as_deref()),
        Temporal::Duration { .. } => WireTag::Duration,
    }
}

/// The wire tag of one zoned datetime's zone spelling: `ZonedDateTime`
/// for a named-zone id (an IANA region or a `UTC`/`GMT`-prefixed zone —
/// the payload that tag demands — `±HH:MM[Zone]` — is exactly what the
/// renderer emits for one), `OffsetDateTime` for every other spelling
/// (see [`temporal_tag`]).
fn zoned_tag(zone: Option<&str>) -> WireTag {
    match zone_region(zone) {
        Some(_) => WireTag::ZonedDateTime,
        None => WireTag::OffsetDateTime,
    }
}

/// The EWKT point spelling the pull decodes (ADR-0181 item 5) — the one
/// emitter beside the parser in [`relate_model::point`].
fn point_ewkt(p: &PointValue) -> String {
    relate_model::point::ewkt(p)
}

/// The value-kind name error messages use (the ADR-0181 tag table's
/// vocabulary, for values that cannot be encoded).
fn value_kind(value: &Value) -> &'static str {
    match value {
        // Bespoke names: Node/Relationship/Path have no wire tag at all,
        // Bytes borrows the pull decoder's own refused-tag name
        // ("Base64", ADR-0181), and Temporal spans seven tags.
        Value::Node(_) => "Node",
        Value::Relationship(_) => "Relationship",
        Value::Path(_) => "Path",
        Value::Bytes(_) => WireTag::Base64.as_str(),
        Value::Temporal(_) => "Temporal",
        // Every other kind's name is the canonical tag table's.
        Value::Null => WireTag::Null.as_str(),
        Value::Bool(_) => WireTag::Boolean.as_str(),
        Value::Int(_) => WireTag::Integer.as_str(),
        Value::Float(_) => WireTag::Float.as_str(),
        Value::String(_) => WireTag::String.as_str(),
        Value::List(_) => WireTag::List.as_str(),
        Value::Map(_) => WireTag::Map.as_str(),
        Value::Point(_) => WireTag::Point.as_str(),
        Value::Uuid(_) => WireTag::Uuid.as_str(),
        Value::Vector { .. } => WireTag::Vector.as_str(),
    }
}

/// Quote one Cypher identifier (label, relationship type, or property key)
/// for interpolation into statement text: backtick-quoted with internal
/// backticks doubled, Neo4j's own escaping. An empty name fails loudly —
/// no identifier is ever interpolated unquoted. Entity names come from the
/// local catalog, not from property values; values are always parameters
/// (ADR-0401 §2).
pub(crate) fn quote_ident(name: &str) -> Result<String, LoadError> {
    if name.is_empty() {
        return Err(LoadError::Push(
            "an empty identifier (label, type, or property key)".to_string(),
        ));
    }
    Ok(quote_identifier_always(name))
}

#[cfg(test)]
mod tests;
