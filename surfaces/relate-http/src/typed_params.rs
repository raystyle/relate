//! The Query API v2 **request** parameter folds, one per request
//! dialect (ADR-0425): a typed request (`application/vnd.neo4j.query`
//! or its versioned family) carries
//! `{"$type": <Cypher type>, "_value": …}` envelopes — the encoding
//! official clients send — while a plain `application/json` request
//! carries plain JSON values, where an envelope-shaped object is a user
//! **map** (byte-for-byte what a real server delivers to Cypher; our
//! earlier unconditional envelope decode was the divergence trap this
//! ADR closes).
//!
//! The typed dialect's value decode is the facade's one tag table
//! (ADR-0743): a `Date` parameter binds a DATE, a `UUID` a UUID, a
//! `Vector` honors its `coordinatesType` — the same decoder the pull
//! path reads responses with, so a typed parameter keeps its Cypher
//! type end to end (`relate push` into a served remote lands the types
//! it pushed). A malformed envelope is a 400 naming the tag and the
//! parameter; a non-envelope value folds plain, so a mixed parameters
//! object keeps working.

use serde_json::{Map, Value as Json};

use std::collections::BTreeMap;

/// A statement request's parameter dialect, resolved from its
/// Content-Type (ADR-0425): the Query API family, including the unversioned
/// v1.0 alias, carries typed envelopes; `application/json` carries plain values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RequestDialect {
    /// Query API envelope parameters decode via
    /// [`relate::typed_param_value`].
    Typed,
    /// `Content-Type: application/json`: plain values through the
    /// engine's [`relate::params_from_map`] — an envelope-shaped
    /// object stays a map.
    Plain,
}

/// The accepted-request-types guidance, stated once — both fail-closed
/// messages carry it (single-line, no reflow artifacts).
const ACCEPTED_REQUEST_TYPES: &str = "application/json for plain parameters, or application/vnd.neo4j.query (v1.0 alias) and its versioned family, including application/vnd.neo4j.query.v1.2, for typed envelope parameters";

/// Resolve the dialect from a request's Content-Type: plain JSON (with
/// any `; charset=…` parameter ignored) is [`RequestDialect::Plain`], a
/// member of the `application/vnd.neo4j.query` family, including its bare
/// v1.0 alias, is [`RequestDialect::Typed`]. Missing or unsupported types
/// fail closed with the accepted spellings.
pub(crate) fn request_dialect(content_type: Option<&str>) -> Result<RequestDialect, String> {
    let Some(value) = content_type else {
        return Err(format!(
            "content-type is required: {ACCEPTED_REQUEST_TYPES}"
        ));
    };
    let media_type = crate::http::lowercased_media_type(value);
    if media_type == crate::http::APPLICATION_JSON {
        return Ok(RequestDialect::Plain);
    }
    if crate::http::is_query_family(&media_type) {
        return Ok(RequestDialect::Typed);
    }
    Err(format!(
        "content-type {media_type:?} is not a statement request type: {ACCEPTED_REQUEST_TYPES}"
    ))
}

/// The one dialect dispatcher (ADR-0425): the request's decoded dialect
/// picks the parameter fold — typed envelopes under the versioned content
/// type, plain JSON under `application/json`. Beside the enum it matches,
/// so the request-decode policy has one home and no response module
/// carries it.
pub(crate) fn request_params(
    dialect: RequestDialect,
    map: Option<&Map<String, Json>>,
) -> Result<BTreeMap<String, relate::Value>, String> {
    // The absent-parameters policy, folded once for both dialects: no
    // map means no params (the folds below take a map).
    let Some(map) = map else {
        return Ok(BTreeMap::new());
    };
    match dialect {
        RequestDialect::Typed => typed_request_params(map),
        RequestDialect::Plain => relate::params_from_map(map),
    }
}

/// The **typed** request fold (ADR-0425 over ADR-0743's decoder): a
/// `parameters` object of `{"$type","_value"}` envelope values — plain
/// values tolerated beside them — becomes engine params through the
/// facade's one tag table, riding the shared per-entry walk (the
/// `parameter <name>:` prefix and ADR-0462's depth check included);
/// the 400 mapping is the caller's, the absent-parameters policy the
/// dispatcher's.
fn typed_request_params(
    map: &Map<String, Json>,
) -> Result<BTreeMap<String, relate::Value>, String> {
    relate::params_from_map_with(map, |value| {
        relate::typed_param_value(value).map_err(|e| e.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_dialect_resolver_fail_closed_spellings() {
        assert!(matches!(
            request_dialect(Some("application/json; charset=utf-8")).unwrap(),
            RequestDialect::Plain
        ));
        assert!(matches!(
            request_dialect(Some("application/vnd.neo4j.query.v1.2")).unwrap(),
            RequestDialect::Typed
        ));
        assert!(matches!(
            request_dialect(Some("application/vnd.neo4j.query")).unwrap(),
            RequestDialect::Typed
        ));
        let Err(missing) = request_dialect(None) else {
            panic!("a missing content-type must fail closed");
        };
        assert!(missing.contains("content-type is required"), "{missing}");
        let Err(unsupported) = request_dialect(Some("text/plain")) else {
            panic!("an unsupported content-type must fail closed");
        };
        assert!(
            unsupported.contains("application/vnd.neo4j.query.v1.2"),
            "{unsupported}"
        );
    }

    /// The dispatcher's absent-parameters policy: no map, no params,
    /// both dialects.
    #[test]
    fn absent_parameters_mean_none_for_both_dialects() {
        for dialect in [
            request_dialect(Some("application/json")).unwrap(),
            request_dialect(Some("application/vnd.neo4j.query.v1.2")).unwrap(),
        ] {
            assert!(request_params(dialect, None).unwrap().is_empty());
        }
    }

    /// The typed fold routes through the facade's table with the route's
    /// `parameter <name>:` prefix: the ticket's lossy binds are engine
    /// types now, and a malformed payload names the parameter and tag.
    #[test]
    fn typed_parameters_bind_engine_types_through_the_shared_table() {
        let map = json!({
            "d": {"$type": "Date", "_value": "2024-01-01"},
            "v": {"$type": "Vector", "_value": {"coordinatesType": "INT8", "coordinates": ["1", "2"]}},
            "n": 5,
        })
        .as_object()
        .unwrap()
        .clone();
        let params = typed_request_params(&map).unwrap();
        assert!(
            matches!(params["d"], relate::Value::Temporal(_)),
            "{:?}",
            params["d"]
        );
        assert!(
            matches!(params["v"], relate::Value::Vector { .. }),
            "{:?}",
            params["v"]
        );
        assert_eq!(params["n"], relate::Value::Int(5));

        let malformed = json!({"d": {"$type": "Date", "_value": "not a date"}})
            .as_object()
            .unwrap()
            .clone();
        let error = typed_request_params(&malformed).unwrap_err();
        assert!(
            error.contains("parameter d") && error.contains("malformed Date"),
            "{error}"
        );
    }
}
