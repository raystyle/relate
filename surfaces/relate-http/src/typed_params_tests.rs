//! The typed request dialect's value-contract tests (ADR-0425 over
//! ADR-0743's decoder), split from `negotiation_tests.rs` when the
//! suite outgrew that file's media-type concern: the scaffold pair
//! ([`typed_params_req`] / [`run_typed_ok`]) and the tests that drive
//! it — decode fidelity, the typed-Accept echo, and the converged
//! payload-shape 400s — one contract per test.

use super::tests::*;
use super::*;
use crate::v2_envelope::tests::body_json;
use serde_json::json;

/// A typed-dialect statement request with a parameters object — the
/// one construction the typed-parameter tests share
/// ([`post_typed`]'s builder twin; the caller dispatches it).
fn typed_params_req(statement: &str, parameters: &serde_json::Value) -> Request {
    post_typed(
        "neo4j",
        &json!({"statement": statement, "parameters": parameters}).to_string(),
    )
}

/// Dispatch a typed-parameter request and return the body of a clean
/// run — 200, no `errors` — the one run scaffold the typed-parameter
/// tests read through.
fn run_typed_ok(db: &Database, req: &Request) -> serde_json::Value {
    let reply = dispatch(db, req, OPEN, &txs());
    let body = body_json(&reply);
    assert_eq!(reply.status, 200, "{body}");
    assert!(body.get("errors").is_none(), "{body}");
    body
}

/// The four-tag parameter fixture the typed-parameter contract tests
/// share: one value per family ADR-0743 item 3 fixed (the temporal,
/// the UUID, the coordinate-kind-honoring Vector, the duration).
fn typed_contract_parameters() -> serde_json::Value {
    json!({
        "d": {"$type": "Date", "_value": "2024-01-01"},
        "u": {"$type": "UUID", "_value": "550e8400-e29b-41d4-a716-446655440000"},
        "v": {"$type": "Vector", "_value": {"coordinatesType": "INT8", "coordinates": ["1", "2"]}},
        "dur": {"$type": "Duration", "_value": "P14DT16H12M"},
    })
}

/// The typed request decodes non-finite floats and points back into
/// engine values (REL8-2033, corpus issue 25).
#[test]
fn typed_request_parameters_decode_points_and_non_finite_floats() {
    let db = db();
    // Request side: a typed non-finite Float binds a FLOAT, not a STRING —
    // the comparison that silently selected nothing.
    let body = run_typed_ok(
        &db,
        &typed_params_req(
            "UNWIND [1.0, 2.0, 3.0] AS x WITH x WHERE x < $limit RETURN count(*) AS n",
            &json!({"limit": {"$type": "Float", "_value": "Infinity"}}),
        ),
    );
    assert_eq!(body["data"]["values"], json!([[3]]), "{body}");
    let body = run_typed_ok(
        &db,
        &typed_params_req(
            "RETURN valueType($limit) AS t",
            &json!({"limit": {"$type": "Float", "_value": "-Infinity"}}),
        ),
    );
    assert_eq!(
        body["data"]["values"],
        json!([["FLOAT NOT NULL"]]),
        "{body}"
    );
    // A typed Point is the EWKT string Neo4j sends, decoded to a point.
    let body = run_typed_ok(
        &db,
        &typed_params_req(
            "RETURN $p.x AS x, $p.y AS y, $p.srid AS srid",
            &json!({"p": {"$type": "Point", "_value": "SRID=7203;POINT (1.0 2.0)"}}),
        ),
    );
    assert_eq!(body["data"]["values"], json!([[1.0, 2.0, 7203]]), "{body}");
}

/// The typed request fold binds the types its tags name (ADR-0743
/// item 3): temporals, UUIDs, and Vectors — the values `relate push`
/// sends — arrive as engine values, so a pushed property keeps its
/// Cypher type on a served remote too. Before the shared decoder each
/// of these bound lossy (REL8-2534): the Date and UUID as their
/// STRINGs, the INT8 Vector as `LIST<FLOAT NOT NULL>`.
#[test]
fn typed_request_parameters_bind_their_cypher_types() {
    let db = db();
    let body = run_typed_ok(
        &db,
        &typed_params_req(
            "RETURN valueType($d) AS d, valueType($u) AS u, valueType($v) AS v, valueType($dur) AS dur",
            &typed_contract_parameters(),
        ),
    );
    assert_eq!(
        body["data"]["values"],
        json!([[
            "DATE NOT NULL",
            "UUID NOT NULL",
            "VECTOR<INTEGER8 NOT NULL>(2) NOT NULL",
            "DURATION NOT NULL",
        ]]),
        "{body}"
    );
}

/// The typed response echoes each parameter under the tag it arrived
/// under — the Vector with its coordinate kind and string coordinates,
/// the UUID under its own kind: `value_to_cypher` crosses
/// `Value::Uuid` as `CypherValue::Uuid` (ADR-0747), so the echo keeps
/// the tag the parameter arrived under.
#[test]
fn typed_parameters_echo_under_the_tag_they_arrived_under() {
    let db = db();
    let req = with_accept(
        typed_params_req(
            "RETURN $d AS d, $u AS u, $v AS v",
            &typed_contract_parameters(),
        ),
        "application/vnd.neo4j.query.v1.2",
    );
    let body = run_typed_ok(&db, &req);
    assert_eq!(
        body["data"]["values"],
        json!([[
            {"$type": "Date", "_value": "2024-01-01"},
            {"$type": "UUID", "_value": "550e8400-e29b-41d4-a716-446655440000"},
            {"$type": "Vector", "_value": {"coordinatesType": "INT8", "coordinates": ["1", "2"]}},
        ]]),
        "{body}"
    );
}

/// The converged payload shapes (ADR-0743 item 4): a JSON-number Float
/// payload, a malformed Date, and a Vector without its
/// coordinatesType are 400s naming the parameter and the tag.
#[test]
fn converged_typed_payload_shapes_are_400s() {
    let db = db();
    for (parameters, needle) in [
        (
            json!({"f": {"$type": "Float", "_value": 1.5}}),
            "malformed Float value",
        ),
        (
            json!({"d": {"$type": "Date", "_value": "not a date"}}),
            "malformed Date value",
        ),
        (
            json!({"v": {"$type": "Vector", "_value": {"coordinates": ["1"]}}}),
            r#"missing string "coordinatesType""#,
        ),
    ] {
        let reply = dispatch(
            &db,
            &typed_params_req("RETURN 1", &parameters),
            OPEN,
            &txs(),
        );
        assert_eq!(reply.status, 400, "{}", body_json(&reply));
        let message = body_json(&reply)["errors"][0]["message"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(message.contains(needle), "{message}");
    }
}
