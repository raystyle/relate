//! The Query API v2 value encoding (ADR-0236): `CypherValue` to the
//! Neo4j Query API v2 JSON forms — the typed
//! `application/vnd.neo4j.query` envelope and the plain
//! `application/json` rendering. The server's `DefaultResponseModule` and
//! the clients' hydration codecs are the contract; this is the server's
//! side of it.

use serde::ser::SerializeSeq;
use serde::{Serialize, Serializer};
use serde_json::{json, Map, Value as Json};

use relate::{Error, Namespace};
use relate_model::value::float_text;

use crate::http::{APPLICATION_JSON, VND_NEO4J_QUERY};
use relate_model::wire;
use relate_model::{Coord, CypherValue};

/// The response media type negotiated from the request's `Accept` header:
/// the plain `application/json` rendering, or the Neo4j Query API v2 media
/// type's typed (`{"$type","_value"}`) encoding. The one place the wire
/// content type and the value encoding are decided together, so a reply can
/// never advertise one encoding and serialize the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseMediaType {
    /// `application/json`: plain JSON values.
    Json,
    /// `application/vnd.neo4j.query`: the typed value encoding (LABS-376).
    Neo4jQuery,
}

impl ResponseMediaType {
    /// The `content-type` header value this media type advertises.
    pub(crate) fn content_type(self) -> &'static str {
        match self {
            Self::Json => APPLICATION_JSON,
            Self::Neo4jQuery => VND_NEO4J_QUERY,
        }
    }

    /// Whether values take the typed (`{"$type","_value"}`) encoding.
    pub(crate) fn typed(self) -> bool {
        matches!(self, Self::Neo4jQuery)
    }
}

/// The negotiated response form: the media type (which decides the value
/// encoding) and the statement's routed namespace, threaded as one `Copy`
/// value. The namespace is `None` only for plan-node arguments, which carry
/// scalars, lists and maps and never an entity — an entity there is a loud
/// error.
#[derive(Clone, Copy)]
pub struct Form {
    /// The negotiated media type: the one carrier of the typed/plain split.
    pub media_type: ResponseMediaType,
    /// The statement's routed namespace.
    pub namespace: Option<Namespace>,
}

impl Form {
    /// Whether values take the typed (`{"$type","_value"}`) encoding.
    pub(crate) fn typed(self) -> bool {
        self.media_type.typed()
    }

    /// A payload that is the same in both forms, tagged when the typed form
    /// was negotiated — the two-form rule, one place. An arm whose two
    /// payloads differ spells its own branches.
    fn encode(self, tag: &str, plain: Json) -> Json {
        if self.typed() {
            tagged(tag, plain)
        } else {
            plain
        }
    }

    /// A bare-Display scalar — a temporal's canonical ISO-8601 string, a
    /// UUID's canonical hyphenated text (ADR-0747): the text is the wire
    /// form, tagged when typed.
    fn display_scalar(self, value: &CypherValue, tag: &str) -> Json {
        self.encode(tag, Json::String(value.to_string()))
    }
}

fn tagged(tag: &str, value: Json) -> Json {
    json!({"$type": tag, "_value": value})
}

/// The Query API v2 value encoding — the Neo4j contract (ADR-0236; the
/// server's `DefaultResponseModule` and the clients' hydration codecs), NOT
/// ADR-0223's kind-tagged wire codec: ADR-0223 is the snapshot/CLI/MCP
/// codec, this surface speaks the HTTP API. The typed form (the negotiated
/// `application/vnd.neo4j.query`) wraps every value as
/// `{"$type": <Cypher type>, "_value": …}`; the plain form
/// (`application/json`) renders plain JSON with entities as plain objects.
/// A client decoder dispatches on `$type` — an ADR-0223 `kind` tag reads
/// as `undefined` to it ("Unknown type: undefined" was exactly that).
///
/// The row writer (ADR-0675) enters at depth 0 with the [`Form`] the reply
/// built; the plan encoder enters through [`v2_map_json_at`] the same way.
///
/// # Errors
///
/// An entity whose namespace has no element-id segment (`system`) has no id
/// the wire form can carry, so the value fails with a typed error rather
/// than fabricating a bare numeric id that `elementId()` disagrees with.
/// The reply refuses such a row before its writer starts
/// ([`carries_entity`]); this error is the encoder's own defence.
pub(crate) fn v2_value_json(value: &CypherValue, form: Form) -> relate::Result<Json> {
    v2_value_json_at(value, form, 0)
}

/// [`v2_value_json`]'s walk with the ADR-0462 `depth` guard (the number of
/// containers enclosing `value`): a container past
/// [`relate::MAX_VALUE_DEPTH`] encodes as JSON `null` instead of
/// recursing. Unreachable behind the checked constructors.
pub(crate) fn v2_value_json_at(
    value: &CypherValue,
    form: Form,
    depth: u32,
) -> relate::Result<Json> {
    use CypherValue as V;

    Ok(match value {
        V::Null => form.encode("Null", Json::Null),
        V::Bool(b) => form.encode("Boolean", json!(b)),
        // Typed JSON carries integers and floats as strings.
        V::Int(i) => {
            if form.typed() {
                tagged("Integer", json!(i.to_string()))
            } else {
                json!(i)
            }
        }
        V::Float(f) => {
            if form.typed() {
                tagged("Float", json!(float_text(*f)))
            } else {
                // Finite floats encode as JSON numbers; non-finite floats
                // encode as `"NaN"`/`"Infinity"`/`"-Infinity"` strings via
                // `wire::json_f64` (ADR-0858).
                wire::json_f64(*f)
            }
        }
        V::Str(s) => form.encode("String", json!(s)),
        // A UUID echoes under its own tag on the typed wire — the Neo4j
        // Query API v2 spelling — and as its canonical hyphenated text on
        // the plain one (ADR-0747).
        V::Uuid(_) => form.display_scalar(value, "UUID"),
        // A byte array: standard padded base64, under the `Base64` tag on
        // the typed wire and bare on the plain one (ADR-0915).
        V::Bytes(_) => form.display_scalar(value, "Base64"),
        V::List(items) => {
            let Some(next) = relate::next_depth(depth) else {
                return Ok(Json::Null);
            };
            form.encode("List", list_json(items, form, next)?)
        }
        V::Map(map) => {
            let Some(next) = relate::next_depth(depth) else {
                return Ok(Json::Null);
            };
            form.encode("Map", Json::Object(v2_map_json_at(map, form, next)?))
        }
        V::Node {
            id,
            labels,
            properties,
        } => {
            let Some(next) = relate::next_depth(depth) else {
                return Ok(Json::Null);
            };
            node_json(*id, labels, properties, form, next)?
        }
        V::Relationship {
            id,
            start_id,
            end_id,
            rel_type,
            properties,
        } => {
            let Some(next) = relate::next_depth(depth) else {
                return Ok(Json::Null);
            };
            relationship_json(*id, *start_id, *end_id, rel_type, properties, form, next)?
        }
        V::Path {
            nodes,
            relationships,
        } => {
            // Alternating [node, rel, node, …, node], typed or plain per
            // the negotiated form.
            if relate::next_depth(depth).is_none() {
                return Ok(Json::Null);
            }
            let mut items = Vec::with_capacity(nodes.len() + relationships.len());
            for (i, n) in nodes.iter().enumerate() {
                // A path's embedded entities are not an extra container
                // level (ADR-0462 depth accounting).
                items.push(v2_value_json_at(n, form, depth)?);
                if let Some(r) = relationships.get(i) {
                    items.push(v2_value_json_at(r, form, depth)?);
                }
            }
            form.encode("Path", Json::Array(items))
        }
        // Temporal values: canonical ISO-8601 strings (the wire codec's
        // documented Display), tagged with the Neo4j type name when typed.
        V::Date(_) => form.display_scalar(value, "Date"),
        V::LocalDateTime(_) => form.display_scalar(value, "LocalDateTime"),
        V::DateTime(_, zone) => {
            // A fixed offset is OffsetDateTime; an IANA zone name is
            // ZonedDateTime (the server's split).
            form.display_scalar(
                value,
                if zone.is_some() {
                    "ZonedDateTime"
                } else {
                    "OffsetDateTime"
                },
            )
        }
        V::Time(_, offset) => form.display_scalar(
            value,
            if offset.is_some() {
                "Time"
            } else {
                "LocalTime"
            },
        ),
        V::Duration(_) => form.display_scalar(value, "Duration"),
        // The Neo4j Query API carries a point as its EWKT string in both
        // encodings (ADR-0236); the `{coordinates, crs}` object was the
        // Relate-only shape, which a client's Point decoder does not know.
        V::Point(p) => form.encode("Point", Json::String(relate_model::point::ewkt(p))),
        V::Vector { coord, coords, .. } => {
            let Some(next) = relate::next_depth(depth) else {
                return Ok(Json::Null);
            };
            if form.typed() {
                tagged(
                    "Vector",
                    json!({
                        // The Neo4j coordinatesType vocabulary (INT8 …
                        // FLOAT64); coordinates are strings there.
                        "coordinatesType": vector_coord_name(coord),
                        "coordinates": coords
                            .iter()
                            .map(|c| Json::String(c.text()))
                            .collect::<Vec<_>>(),
                    }),
                )
            } else {
                // A plain vector is exactly a list of its coordinates —
                // the packed read widens each coordinate to the FLOAT
                // value the `Value` walk produced (ADR-0706).
                list_json(
                    &coords
                        .iter()
                        .map(|c| match c {
                            Coord::I(n) => V::Int(n),
                            Coord::F(f) => V::Float(f),
                        })
                        .collect::<Vec<_>>(),
                    form,
                    next,
                )?
            }
        }
        // Geometry is a Relate extension the Neo4j client codecs do not
        // know: typed reports it honestly as the string the spec documents,
        // plain keeps ADR-0223's wire object — the two forms carry
        // different payloads, so this arm keeps its own branches.
        V::Geometry(_) => {
            if form.typed() {
                tagged("Unsupported", json!(format!("{value}")))
            } else {
                wire::value_to_wire_json(value)
            }
        }
    })
}

/// A list of values encoded one level down — the guarded container walk the
/// `List` arm and the plain `Vector` arm share.
fn list_json(items: &[CypherValue], form: Form, next: u32) -> relate::Result<Json> {
    let mut encoded = Vec::with_capacity(items.len());
    for item in items {
        encoded.push(v2_value_json_at(item, form, next)?);
    }
    Ok(Json::Array(encoded))
}

/// One node as the v2 entity object: the plain Neo4j field names, or the
/// typed `_`-prefixed twin — one construction, the keys selected by form.
fn node_json(
    id: i64,
    labels: &[String],
    properties: &indexmap::IndexMap<String, CypherValue>,
    form: Form,
    next: u32,
) -> relate::Result<Json> {
    let element_id = element_id(id, form.namespace, ElementKind::Node)?;
    let properties = Json::Object(v2_map_json_at(properties, form, next)?);
    let (id_key, labels_key, properties_key) = if form.typed() {
        ("_element_id", "_labels", "_properties")
    } else {
        ("elementId", "labels", "properties")
    };
    let mut node = Map::new();
    node.insert(id_key.into(), Json::String(element_id));
    node.insert(labels_key.into(), json!(labels));
    node.insert(properties_key.into(), properties);
    Ok(form.encode("Node", Json::Object(node)))
}

/// One relationship as the v2 entity object — [`node_json`]'s twin.
fn relationship_json(
    id: i64,
    start_id: i64,
    end_id: i64,
    rel_type: &str,
    properties: &indexmap::IndexMap<String, CypherValue>,
    form: Form,
    next: u32,
) -> relate::Result<Json> {
    let rel_id = element_id(id, form.namespace, ElementKind::Rel)?;
    let start = element_id(start_id, form.namespace, ElementKind::Node)?;
    let end = element_id(end_id, form.namespace, ElementKind::Node)?;
    let properties = Json::Object(v2_map_json_at(properties, form, next)?);
    let (id_key, start_key, end_key, type_key, properties_key) = if form.typed() {
        (
            "_element_id",
            "_start_node_element_id",
            "_end_node_element_id",
            "_type",
            "_properties",
        )
    } else {
        (
            "elementId",
            "startNodeElementId",
            "endNodeElementId",
            "type",
            "properties",
        )
    };
    let mut relationship = Map::new();
    relationship.insert(id_key.into(), Json::String(rel_id));
    relationship.insert(start_key.into(), Json::String(start));
    relationship.insert(end_key.into(), Json::String(end));
    relationship.insert(type_key.into(), Json::String(rel_type.to_string()));
    relationship.insert(properties_key.into(), properties);
    Ok(form.encode("Relationship", Json::Object(relationship)))
}

/// A property/map value under the v2 encoding, with the ADR-0462 `depth`
/// guard. Each caller supplies the namespace it may encode under: the row
/// writer the statement's, the plan encoder `None` — so an entity in a plan
/// argument is a loud error rather than borrowing the statement's namespace.
pub(crate) fn v2_map_json_at(
    map: &indexmap::IndexMap<String, CypherValue>,
    form: Form,
    depth: u32,
) -> relate::Result<Map<String, Json>> {
    map.iter()
        .map(|(k, v)| Ok((k.clone(), v2_value_json_at(v, form, depth)?)))
        .collect()
}

/// Which entity kind an element id encodes (the `4`/`5` digit and the
/// `n`/`r` prefix travel together in [`element_id`]).
#[derive(Clone, Copy)]
enum ElementKind {
    Node,
    Rel,
}

/// The ADR-0554 element id (`4:<segment>:n<id>` / `5:<segment>:r<id>`) the
/// engine constructors produce — never the bare numeric id. Two states have
/// no id the wire can carry, and each says so instead of fabricating one:
/// no namespace at all (plan-node arguments, which carry scalars, lists and
/// maps and never an entity — a contract violation if one appears), and
/// `system`, which has no element-id segment yet a statement routed there
/// can yield an entity through a procedure or a catalog clause.
fn element_id(id: i64, namespace: Option<Namespace>, kind: ElementKind) -> relate::Result<String> {
    let Some(namespace) = namespace else {
        return Err(Error::internal("plan arguments carry no entities"));
    };
    let encoded = match kind {
        ElementKind::Node => relate::node_element_id(id, namespace),
        ElementKind::Rel => relate::rel_element_id(id, namespace),
    };
    encoded.ok_or_else(missing_element_id_error)
}

/// Whether a value carries an entity, directly or inside a container — the
/// fact that decides whether a namespace needs an element-id segment for
/// this value. One predicate for the reply's pre-flight refusal and the
/// encoder's own error.
pub(crate) fn carries_entity(value: &relate::Value) -> bool {
    // Exhaustive on purpose: a new value variant must decide whether it can
    // carry an entity, and the pre-writer refusal must cover exactly the
    // shapes the writer descends into.
    use relate::Value as V;
    match value {
        V::Node(_) | V::Relationship(_) | V::Path(_) => true,
        V::List(items) => items.iter().any(carries_entity),
        V::Map(map) => map.values().any(carries_entity),
        // A packed vector (ADR-0706) holds only finite numbers by
        // construction, so it never carries an entity — the typed form
        // spells them as numbers and the plain form never descends.
        V::Null
        | V::Bool(_)
        | V::Int(_)
        | V::Float(_)
        | V::String(_)
        | V::Vector { .. }
        | V::Temporal(_)
        | V::Point(_)
        | V::Uuid(_)
        | V::Bytes(_) => false,
    }
}

/// The one refusal for an entity whose namespace has no element-id segment
/// (`elementId()` raises the same text).
pub(crate) fn missing_element_id_error() -> Error {
    Error::execution("elements of this namespace have no element ids")
}

/// Refuse rows that carry an entity under a namespace with no element-id
/// segment: the wire form has no id to carry, and the ADR-0675 writer
/// encodes lazily, so the refusal has to happen before a row is written
/// rather than failing a chunk mid-stream. The scan is skipped entirely
/// unless the namespace lacks a segment (`system` is the only one), and
/// [`carries_entity`] descends into containers, so `collect(n)` / `{a: n}`
/// are caught too. The one check: the collected reply runs it over the
/// whole result, the statement streamer (`crate::streamed`) per batch.
pub(crate) fn refuse_entities_without_element_ids(
    namespace: Namespace,
    rows: &[Vec<relate::Value>],
) -> Result<(), Error> {
    if namespace.element_id_segment().is_none() && rows.iter().flatten().any(carries_entity) {
        return Err(missing_element_id_error());
    }
    Ok(())
}

/// The Neo4j `coordinatesType` vocabulary for a vector's coordinate kind:
/// the one shared mapping ([`VectorCoordKind::query_api_name`]). A kind
/// with no Query API name (`FLOAT16`, `BFLOAT16` — relate-specific
/// extensions) falls back to its canonical engine name, the spelling the
/// pull decoder's alias vocabulary resolves.
fn vector_coord_name(coord: &relate_model::VectorCoordKind) -> &'static str {
    coord
        .query_api_name()
        .unwrap_or_else(|| coord.canonical_name())
}

/// The `values` array: each row an array of its v2-encoded values.
pub(crate) struct RowsView<'a> {
    pub(crate) rows: &'a [Vec<relate::Value>],
    pub(crate) form: Form,
}

impl Serialize for RowsView<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut rows = serializer.serialize_seq(Some(self.rows.len()))?;
        for row in self.rows {
            rows.serialize_element(&RowView {
                row,
                form: self.form,
            })?;
        }
        rows.end()
    }
}

/// One row as an array of its v2-encoded values — the element of the
/// `values` array, and what the statement streamer writes per row.
pub(crate) struct RowView<'a> {
    row: &'a [relate::Value],
    form: Form,
}

impl<'a> RowView<'a> {
    pub(crate) fn new(row: &'a [relate::Value], form: Form) -> Self {
        Self { row, form }
    }
}

impl Serialize for RowView<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut values = serializer.serialize_seq(Some(self.row.len()))?;
        for value in self.row {
            values.serialize_element(&CellView {
                value,
                form: self.form,
            })?;
        }
        values.end()
    }
}

/// One cell as a v2-encoded value: serializes scalars directly via
/// [`serde::Serialize`] without converting to [`CypherValue`] or allocating
/// an intermediate [`serde_json::Value`] DOM, falling back to [`v2_value_json`]
/// for non-scalars.
pub(crate) struct CellView<'a> {
    pub(crate) value: &'a relate::Value,
    pub(crate) form: Form,
}

impl Serialize for CellView<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.value {
            relate::Value::Null => {
                if self.form.typed() {
                    serialize_tagged(serializer, "Null", &())
                } else {
                    serializer.serialize_unit()
                }
            }
            relate::Value::Bool(b) => {
                if self.form.typed() {
                    serialize_tagged(serializer, "Boolean", b)
                } else {
                    serializer.serialize_bool(*b)
                }
            }
            relate::Value::Int(i) => {
                if self.form.typed() {
                    serialize_tagged(serializer, "Integer", &i.to_string())
                } else {
                    serializer.serialize_i64(*i)
                }
            }
            relate::Value::Float(f) => {
                if self.form.typed() {
                    serialize_tagged(serializer, "Float", &float_text(*f))
                } else if let Some(non_finite) = relate_model::value::non_finite_float_text_of(*f) {
                    serializer.serialize_str(non_finite)
                } else {
                    serializer.serialize_f64(*f)
                }
            }
            relate::Value::String(s) => {
                if self.form.typed() {
                    serialize_tagged(serializer, "String", s.as_ref())
                } else {
                    serializer.serialize_str(s)
                }
            }
            other => {
                let encoded = v2_value_json(&relate::value_to_cypher(other), self.form)
                    .map_err(serde::ser::Error::custom)?;
                encoded.serialize(serializer)
            }
        }
    }
}

fn serialize_tagged<S: Serializer, T: ?Sized + Serialize>(
    serializer: S,
    tag: &str,
    value: &T,
) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeMap;
    let mut map = serializer.serialize_map(Some(2))?;
    map.serialize_entry("$type", tag)?;
    map.serialize_entry("_value", value)?;
    map.end()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn cell_view_matches_v2_value_json_differentially() {
        let test_values = vec![
            relate::Value::Null,
            relate::Value::Bool(true),
            relate::Value::Bool(false),
            relate::Value::Int(0),
            relate::Value::Int(42),
            relate::Value::Int(-123456789),
            relate::Value::Int(i64::MAX),
            relate::Value::Int(i64::MIN),
            relate::Value::Float(0.0),
            relate::Value::Float(-0.0),
            relate::Value::Float(1.0),
            relate::Value::Float(std::f64::consts::PI),
            relate::Value::Float(1e20),
            relate::Value::Float(-1e-15),
            relate::Value::Float(f64::NAN),
            relate::Value::Float(f64::INFINITY),
            relate::Value::Float(f64::NEG_INFINITY),
            relate::Value::String(Arc::from("")),
            relate::Value::String(Arc::from("hello world")),
            relate::Value::String(Arc::from("quote: \" and newline: \n and tab: \t")),
            relate::Value::String(Arc::from("unicode: 🦀 and emoji: \u{1F600}")),
            // Non-scalar fallback check:
            relate::Value::List(Arc::new(vec![relate::Value::Int(1), relate::Value::Int(2)])),
        ];

        for media_type in [ResponseMediaType::Json, ResponseMediaType::Neo4jQuery] {
            let form = Form {
                media_type,
                namespace: Some(Namespace::Neo4j),
            };
            for value in &test_values {
                let cell_json = serde_json::to_string(&CellView { value, form })
                    .expect("CellView serializes to JSON");
                let dom_json = serde_json::to_string(
                    &v2_value_json(&relate::value_to_cypher(value), form)
                        .expect("v2_value_json encodes value"),
                )
                .expect("DOM serializes to JSON");
                assert_eq!(
                    cell_json, dom_json,
                    "differential mismatch for {value:?} under media_type={media_type:?}"
                );
            }
        }
    }
}
