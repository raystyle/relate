//! Unit tests for the one error shape (ADR-0502 §2, ADR-0745) — the
//! rendering the result channel and the out-param channel share.

use crate::abi::{boundary_error_json, engine_error_json, error_shape_json, panic_message};
use relate::{
    binding_error_metadata, error_info, Error, ErrorInfo, ErrorStage, INTERNAL_ERROR_INFO,
    INTERNAL_ERROR_KIND, INTERNAL_MESSAGE,
};

/// The shape renders with the documented keys, in the documented order,
/// and round-trips through a JSON parser — a message carrying quotes,
/// newlines and unicode escapes correctly.
#[test]
fn error_shape_json_renders_the_documented_keys_and_escapes_the_message() {
    let info = ErrorInfo {
        neo4j_code: "Neo.ClientError.Statement.SyntaxError",
        gql_status: "42N06",
        stage: ErrorStage::Compile,
        retryable: false,
    };
    let json = error_shape_json(&info, "SyntaxError", "quote \" newline\n unicode é", None);
    // The documented byte order of the shape (ADR-0502 §2, ADR-0745).
    assert_eq!(
        json.as_str(),
        "{\"code\":\"Neo.ClientError.Statement.SyntaxError\",\"gql_status\":\"42N06\",\"stage\":\"compile\",\"retryable\":false,\"kind\":\"SyntaxError\",\"message\":\"quote \\\" newline\\n unicode é\"}"
    );
    let parsed: serde_json::Value = serde_json::from_str(json.as_str()).unwrap();
    assert_eq!(parsed["code"], "Neo.ClientError.Statement.SyntaxError");
    assert_eq!(parsed["gql_status"], "42N06");
    assert_eq!(parsed["stage"], "compile");
    assert_eq!(parsed["retryable"], false);
    assert_eq!(parsed["kind"], "SyntaxError");
    assert_eq!(parsed["message"], "quote \" newline\n unicode é");
    assert_eq!(parsed.as_object().unwrap().len(), 6);
}

/// A located error carries `line`, `column` and `offset` after `message`
/// (ADR-0824); an unlocated one carries none of them.
#[test]
fn a_located_error_shape_carries_its_position() {
    let located = Error::semantic("bad")
        .at(relate::Span::new(7, 8))
        .resolve_position("RETURN 1");
    let parsed: serde_json::Value =
        serde_json::from_str(engine_error_json(&located).as_str()).unwrap();
    assert_eq!(parsed["message"], located.to_string());
    assert_eq!(
        (
            parsed["line"].clone(),
            parsed["column"].clone(),
            parsed["offset"].clone()
        ),
        (1.into(), 8.into(), 7.into())
    );
    let plain: serde_json::Value =
        serde_json::from_str(engine_error_json(&Error::semantic("bad")).as_str()).unwrap();
    assert!(plain.get("line").is_none() && plain.get("column").is_none());
}

/// Every stage renders as its ABI spelling — the exhaustive match cannot
/// compile without one.
#[test]
fn error_shape_stage_spellings() {
    for (stage, expected) in [
        (ErrorStage::Compile, "compile"),
        (ErrorStage::Runtime, "runtime"),
        (ErrorStage::Internal, "internal"),
    ] {
        let info = ErrorInfo {
            neo4j_code: "code",
            gql_status: "gql",
            stage,
            retryable: false,
        };
        assert!(error_shape_json(&info, "k", "m", None)
            .as_str()
            .contains(&format!("\"stage\":\"{expected}\"")));
    }
}

/// The engine classification and binding kind render beside the engine's
/// own message, and the boundary classification beside the boundary's own
/// message — one shape, two sources, both single-sourced off
/// `error_info` and `binding_error_metadata` (the boundary off the row
/// `relate-error` publishes as `INTERNAL_ERROR_INFO` and the kind
/// `relate` publishes as `INTERNAL_ERROR_KIND`).
#[test]
fn engine_and_boundary_renderings_derive_from_the_engine_tables() {
    // An engine error: the classification, the kind and the message all
    // come from the engine (here the retryable write-write conflict).
    let conflict = engine_error_json(&Error::Conflict);
    let parsed: serde_json::Value = serde_json::from_str(conflict.as_str()).unwrap();
    let info = error_info(&Error::Conflict);
    assert_eq!(parsed["code"], info.neo4j_code);
    assert_eq!(parsed["gql_status"], info.gql_status);
    assert_eq!(parsed["stage"], "runtime");
    assert_eq!(parsed["retryable"], true);
    assert_eq!(parsed["kind"], "WriteConflict");
    assert_eq!(parsed["message"], "write-write conflict");

    // A boundary failure: the internal-class row of the engine's table,
    // the boundary's internal kind, beside the boundary's own message.
    let boundary = boundary_error_json("null pointer");
    let parsed: serde_json::Value = serde_json::from_str(boundary.as_str()).unwrap();
    assert_eq!(parsed["code"], INTERNAL_ERROR_INFO.neo4j_code);
    assert_eq!(parsed["gql_status"], INTERNAL_ERROR_INFO.gql_status);
    assert_eq!(parsed["stage"], "internal");
    assert_eq!(parsed["retryable"], false);
    assert_eq!(parsed["kind"], INTERNAL_ERROR_KIND);
    assert_eq!(parsed["message"], "null pointer");
}

/// The in-process embedder's message policy (ADR-0745): the internal
/// *stage's* storage and locked messages cross — naming the store the
/// embedding host itself supplied — each carrying its binding kind, so
/// a client branches on the class without parsing the message.
#[test]
fn internal_stage_storage_messages_cross_with_their_kind() {
    // The reporter's case (gh #1083): a storage refusal's own text and
    // machine kind, where this boundary used to answer "internal error".
    for e in [
        Error::storage("ambiguous legacy storage role at /site/store/wal"),
        Error::Locked("/site/store".into()),
    ] {
        let json = engine_error_json(&e);
        let parsed: serde_json::Value = serde_json::from_str(json.as_str()).unwrap();
        let (kind, _) = binding_error_metadata(&e);
        assert_eq!(parsed["stage"], "internal", "{}", json.as_str());
        assert_eq!(parsed["kind"], kind, "{}", json.as_str());
        assert_eq!(parsed["message"], e.to_string(), "{}", json.as_str());
    }
    // The storage family shares the one kind an embedder retries or
    // repairs on.
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(
            engine_error_json(&Error::storage("checkpoint failed")).as_str()
        )
        .unwrap()["kind"],
        "StorageError"
    );
}

/// The engine-internal *variant* keeps the fixed text even in process
/// (ADR-0745 item 2): its Display is where the engine's own panic
/// containment ships wrapped payloads, and those never ride the shape —
/// `RELATE_FFI_LOG=1` is the operator's channel for the original.
#[test]
fn engine_internal_text_and_panic_payloads_never_ride_the_shape() {
    let json = engine_error_json(&Error::internal("query worker thread panicked: boom"));
    let parsed: serde_json::Value = serde_json::from_str(json.as_str()).unwrap();
    assert_eq!(parsed["stage"], "internal", "{}", json.as_str());
    assert_eq!(parsed["kind"], INTERNAL_ERROR_KIND, "{}", json.as_str());
    assert_eq!(parsed["message"], INTERNAL_MESSAGE, "{}", json.as_str());
    assert!(
        !json.as_str().contains("boom"),
        "the wrapped payload must not ride the shape: {}",
        json.as_str()
    );

    // A caught panic at this boundary is the same policy: the payload
    // never crosses.
    let panicked = panic_message(Box::new("boom in conn op"));
    assert_eq!(panicked, INTERNAL_MESSAGE);
    assert!(!panicked.contains("boom"));
}
