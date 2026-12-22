use std::collections::{BTreeMap, BTreeSet};

use super::session::{serve_session, Session, SessionError, TOO_LARGE_REFUSAL};
use super::*;
use crate::jsonrpc::{decode_request, decode_request_as, INTERNAL_ERROR, INVALID_REQUEST};
use relate_model::folder_codec::{
    CheckAnswer, CodecGraph, CodecInfo, CodecNode, CodecRel, Decoded, EncodeGraph, Encoded,
    FolderCodec, FolderPatch, NodeKey, RefusalPoint,
};
use relate_model::{CypherValue, IndexMap};
use serde_json::json;

mod budget;
mod cache;
mod loopback;
mod lru;
mod methods;
mod session;
mod state;
mod support;
mod wire;

use support::*;

#[test]
fn every_request_round_trips_through_the_line() {
    let files = files();
    let graph = encode_graph();
    let ontology = ontology();
    let paths = select_paths();
    let settings = CodecSettings(serde_json::Map::from_iter([(
        "bodies".to_string(),
        json!(["summary"]),
    )]));
    let state = CodecState(serde_json::Map::from_iter([(
        "learned".to_string(),
        json!(1),
    )]));
    let rels = encode_rels();
    let (no_settings, no_state) = (CodecSettings::default(), CodecState::default());
    let requests = [
        CodecRequest::initialize(&no_settings),
        CodecRequest::initialize(&settings),
        CodecRequest::Select(SelectParams {
            paths: Cow::Borrowed(&paths),
            ontology: WireOntology::None,
        }),
        CodecRequest::Select(SelectParams {
            paths: Cow::Borrowed(&paths),
            ontology: WireOntology::inline(&ontology),
        }),
        CodecRequest::Decode(DecodeParams {
            files: inline_files(&files),
            ontology: WireOntology::None,
            ..DecodeParams::default()
        }),
        CodecRequest::Decode(DecodeParams {
            files: inline_files(&files),
            ontology: WireOntology::inline(&ontology),
            ..DecodeParams::default()
        }),
        CodecRequest::Encode(EncodeParams {
            files: inline_files(&files),
            graph: Cow::Borrowed(&graph),
            ontology: WireOntology::None,
            ..EncodeParams::default()
        }),
        CodecRequest::Encode(EncodeParams {
            files: inline_files(&files),
            graph: Cow::Borrowed(&graph),
            ontology: WireOntology::inline(&ontology),
            ..EncodeParams::default()
        }),
        CodecRequest::Check(CheckParams {
            paths: Cow::Borrowed(&paths),
            files: inline_files(&files),
            delta: Cow::Owned(delta()),
            ontology: WireOntology::inline(&ontology),
        }),
        CodecRequest::implicit_keys(&no_state),
        CodecRequest::implicit_keys(&state),
        CodecRequest::legacy_rel_identities(&rels),
    ];
    for (id, request) in requests.iter().enumerate() {
        let line = request.to_line(id as u64).unwrap();
        let decoded = decode_request_as::<&RawValue>(line.as_bytes()).unwrap();
        assert_eq!(decoded.id, Some(json!(id)));
        assert_eq!(decoded.method, request.method().as_str());
        let typed = CodecRequest::from_parts(&decoded.method, decoded.params).unwrap();
        assert_eq!(&typed, request);
    }
}

#[test]
fn the_method_vocabulary_parses_its_own_spellings() {
    for method in CodecMethod::ALL {
        assert_eq!(CodecMethod::parse(method.as_str()), Some(method));
    }
    assert_eq!(CodecMethod::parse("tools/call"), None);
    let refused = CodecRequest::from_parts("tools/call", Some(&*raw(json!({})))).unwrap_err();
    assert_eq!(refused.code, METHOD_NOT_FOUND);
    let refused = CodecRequest::from_parts("decode", None).unwrap_err();
    assert_eq!(refused.code, INVALID_PARAMS);
    let refused =
        CodecRequest::from_parts("decode", Some(&*raw(json!({"files": [], "x": 1})))).unwrap_err();
    assert_eq!(refused.code, INVALID_PARAMS);
}

#[test]
fn a_session_answers_every_method_with_its_typed_result() {
    let files = files();
    let graph = encode_graph();
    let (outcome, answers) = session(
        &[
            init_line(1),
            decode_line(2, &files, None),
            encode_line(3, &files, &graph, None),
        ],
        MAX_CODEC_MESSAGE_BYTES,
    );
    assert_eq!(outcome, Ok(()));
    let initialized: InitializeResult = decode_response(answers[0].as_bytes(), 1).unwrap();
    assert_eq!(initialized.into_info(), Ok(info()));
    let decoded: DecodeResult = decode_response(answers[1].as_bytes(), 2).unwrap();
    let empty_state = CodecState::default();
    let empty_vectors = BTreeSet::new();
    assert_eq!(
        decoded,
        Fake::new()
            .decode(DecodeInput {
                files: &files,
                ontology: None,
                state: &empty_state,
                value_encoding: 0,
            })
            .unwrap()
            .into()
    );
    let patch: EncodeResult = decode_response(answers[2].as_bytes(), 3).unwrap();
    assert_eq!(
        patch,
        Fake::new()
            .encode(EncodeInput {
                files: &files,
                graph: &graph,
                ontology: None,
                state: &empty_state,
                vector_properties: &empty_vectors,
            })
            .unwrap()
            .into()
    );
    assert_eq!(patch.keys[0].key, "a.txt#1");
}

#[test]
fn a_check_names_its_files_then_admits_and_refuses_typed() {
    let files = files();
    let delta = delta();
    let asked = vec!["a.txt".to_string()];
    let mut doubled = delta.clone();
    doubled.nodes[0].labels.push("Extra".into());
    let (outcome, answers) = session(
        &[
            init_line(1),
            check_line(2, &[], &[], &delta),
            check_line(3, &asked, &files, &delta),
            check_line(4, &asked, &[], &delta),
            check_line(5, &[], &[], &doubled),
        ],
        MAX_CODEC_MESSAGE_BYTES,
    );
    assert_eq!(outcome, Ok(()));
    let need: CheckAnswer = decode_response(answers[1].as_bytes(), 2).unwrap();
    assert_eq!(need, CheckAnswer::Need(asked.clone()));
    assert_eq!(
        serde_json::from_str::<Value>(&answers[1]).unwrap()["result"],
        json!({"answer": "need", "paths": ["a.txt"]})
    );
    let admit: CheckAnswer = decode_response(answers[2].as_bytes(), 3).unwrap();
    assert_eq!(admit, CheckAnswer::Admit);
    for (answer, id, kind) in [
        (&answers[3], 4, CodecErrorKind::Malformed),
        (&answers[4], 5, CodecErrorKind::Unsupported),
    ] {
        match decode_response::<CheckAnswer>(answer.as_bytes(), id) {
            Err(CodecWireError::Codec(error)) => assert_eq!(error.kind, kind),
            other => panic!("a typed refusal, got {other:?}"),
        }
    }
}

#[test]
fn the_refusal_point_is_absent_for_commit_and_named_otherwise() {
    let old_info = json!({"name": "lines", "version": "0.1.0", "fileExtensions": ["txt"]});
    assert_eq!(
        serde_json::from_value::<CodecInfo>(old_info.clone())
            .unwrap()
            .refusal_point,
        RefusalPoint::Commit,
        "a codec that names none refuses at commit"
    );
    assert_eq!(serde_json::to_value(info()).unwrap(), old_info);
    for (point, text) in [
        (RefusalPoint::Total, "total"),
        (RefusalPoint::Checkpoint, "checkpoint"),
    ] {
        let declared = CodecInfo {
            refusal_point: point,
            ..info()
        };
        let line = serde_json::to_value(&declared).unwrap();
        assert_eq!(line["refusalPoint"], json!(text));
        assert_eq!(serde_json::from_value::<CodecInfo>(line).unwrap(), declared);
    }
    let refused = serde_json::from_value::<CodecInfo>(json!({
        "name": "lines", "version": "0.1.0", "fileExtensions": [], "refusalPoint": "never"
    }));
    assert!(refused.is_err());
    let refused = CodecRequest::from_parts("check", Some(&*raw(json!({"paths": [], "files": [], "delta": {"nodes": [], "rels": [], "endpoints": [], "deleted": []}, "x": 1}))))
    .unwrap_err();
    assert_eq!(refused.code, INVALID_PARAMS);
}

#[test]
fn the_ontology_reaches_the_handler_on_decode_and_encode() {
    let files = files();
    let graph = encode_graph();
    let ontology = ontology();
    let (outcome, answers) = session(
        &[
            init_line(1),
            decode_line(2, &files, Some(&ontology)),
            encode_line(3, &files, &graph, Some(&ontology)),
        ],
        MAX_CODEC_MESSAGE_BYTES,
    );
    assert_eq!(outcome, Ok(()));
    let decoded: CodecGraph = decode_response(answers[1].as_bytes(), 2).unwrap();
    assert_eq!(decoded.nodes[0].props["ontology"], CypherValue::Bool(true));
    let patch: FolderPatch = decode_response(answers[2].as_bytes(), 3).unwrap();
    assert_eq!(patch.deletes, vec!["mapped.txt".to_string()]);
}

#[test]
fn the_ontology_opt_in_is_absent_from_the_old_wire_shape() {
    let files = files();
    let params = decode_request(decode_line(1, &files, None).as_bytes())
        .unwrap()
        .params
        .unwrap();
    assert_eq!(
        params,
        json!({"files": [{"path": "a.txt", "bytes": "YWxwaGEK"}], "valueEncoding": 0})
    );
    let old_encode = json!({"files": [], "graph": {"nodes": [], "rels": []}});
    assert_eq!(
        CodecRequest::from_parts("encode", Some(&*raw(old_encode))).unwrap(),
        CodecRequest::Encode(EncodeParams {
            files: Vec::new(),
            graph: Cow::Owned(EncodeGraph::default()),
            ontology: WireOntology::None,
            ..EncodeParams::default()
        })
    );

    let old_info = json!({"name": "lines", "version": "0.1.0", "fileExtensions": ["txt"]});
    assert_eq!(
        serde_json::from_value::<CodecInfo>(old_info.clone()).unwrap(),
        info()
    );
    assert_eq!(serde_json::to_value(info()).unwrap(), old_info);

    let opted_in = CodecInfo {
        wants_ontology: true,
        ..info()
    };
    let line = serde_json::to_value(&opted_in).unwrap();
    assert_eq!(line["wantsOntology"], json!(true));
    assert_eq!(serde_json::from_value::<CodecInfo>(line).unwrap(), opted_in);
    let refused = CodecRequest::from_parts(
        "decode",
        Some(&*raw(json!({"files": [], "ontology": {}, "extra": 1}))),
    )
    .unwrap_err();
    assert_eq!(refused.code, INVALID_PARAMS);
}

#[test]
fn a_codec_refusal_reaches_the_host_typed_and_the_session_continues() {
    let mut graph = encode_graph();
    graph.nodes[0].labels.push("Extra".into());
    let (outcome, answers) = session(
        &[
            init_line(1),
            decode_line(2, &[], None),
            encode_line(3, &files(), &graph, None),
        ],
        MAX_CODEC_MESSAGE_BYTES,
    );
    assert_eq!(outcome, Ok(()));
    assert_eq!(
        decode_response::<CodecGraph>(answers[1].as_bytes(), 2),
        Err(CodecWireError::Codec(CodecError::malformed("no files")))
    );
    assert_eq!(
        decode_response::<FolderPatch>(answers[2].as_bytes(), 3),
        Err(CodecWireError::Codec(CodecError::unsupported("two labels")))
    );
}

#[test]
fn a_request_before_initialize_or_a_foreign_protocol_ends_the_session() {
    let (outcome, answers) = session(&[decode_line(1, &files(), None)], MAX_CODEC_MESSAGE_BYTES);
    assert_eq!(
        outcome,
        Err("'decode' before 'initialize' (error -32600)".to_string())
    );
    assert!(matches!(
        decode_response::<CodecGraph>(answers[0].as_bytes(), 1),
        Err(CodecWireError::Rpc(RpcError {
            code: INVALID_REQUEST,
            ..
        }))
    ));

    let foreign = CodecRequest::Initialize(InitializeParams {
        protocol: "relate-codec/2".into(),
        settings: Cow::Owned(CodecSettings::default()),
    });
    let (outcome, answers) = session(&[foreign.to_line(1).unwrap()], MAX_CODEC_MESSAGE_BYTES);
    assert!(outcome.unwrap_err().contains("relate-codec/2"));
    assert!(matches!(
        decode_response::<InitializeResult>(answers[0].as_bytes(), 1),
        Err(CodecWireError::Rpc(RpcError {
            code: INVALID_PARAMS,
            ..
        }))
    ));

    let twice = init_line(1);
    let (outcome, answers) = session(&[twice.clone(), twice], MAX_CODEC_MESSAGE_BYTES);
    assert_eq!(
        outcome,
        Err("the session is already initialized (error -32600)".to_string())
    );
    assert_eq!(answers.len(), 2);
}

#[test]
fn malformed_and_idless_lines_are_refused() {
    let (outcome, answers) = session(&["not json".to_string()], MAX_CODEC_MESSAGE_BYTES);
    assert!(outcome.is_err());
    let response: Response = serde_json::from_str(&answers[0]).unwrap();
    assert_eq!(response.id, Value::Null);

    let idless = r#"{"jsonrpc":"2.0","method":"decode","params":{"files":[]}}"#;
    let (outcome, _) = session(&[idless.to_string()], MAX_CODEC_MESSAGE_BYTES);
    assert!(outcome.unwrap_err().contains("no notifications"));
}

#[test]
fn the_message_cap_bounds_both_directions() {
    let initialize = init_line(1);
    let cap = initialize.len() as u64 + 8;
    let (outcome, _) = session(&[initialize.clone(), "x".repeat(cap as usize + 1)], cap);
    assert!(outcome.unwrap_err().contains("message cap"));

    let decode = decode_line(
        2,
        &[FolderFile {
            path: "p".repeat(60),
            bytes: Vec::new(),
        }],
        None,
    );
    let cap = 200;
    assert!(decode.len() < cap as usize);
    let (outcome, answers) = session(&[initialize, decode], cap);
    assert_eq!(outcome, Ok(()));
    assert!(decode_response::<InitializeResult>(answers[0].as_bytes(), 1).is_ok());
    let refused = decode_response::<CodecGraph>(answers[1].as_bytes(), 2).unwrap_err();
    assert!(
        matches!(&refused, CodecWireError::Rpc(RpcError { code: INTERNAL_ERROR, message })
            if message.contains("message cap")),
        "{refused:?}"
    );
}

#[test]
fn the_host_refuses_a_foreign_id_a_foreign_protocol_and_a_wrong_shape() {
    let patch = serde_json::to_value(FolderPatch::default()).unwrap();
    let line = Response::success(json!(9), patch).to_line();
    assert_eq!(
        decode_response::<FolderPatch>(line.as_bytes(), 1),
        Err(CodecWireError::IdMismatch {
            expected: 1,
            got: json!(9)
        })
    );
    let line = Response::success(json!(1), json!({"nodes": 1})).to_line();
    assert!(matches!(
        decode_response::<CodecGraph>(line.as_bytes(), 1),
        Err(CodecWireError::Malformed { .. })
    ));
    let foreign = InitializeResult {
        protocol: "relate-codec/0".into(),
        codec: info(),
    };
    assert_eq!(
        foreign.into_info(),
        Err(CodecWireError::ProtocolMismatch {
            spoke: "relate-codec/0".into()
        })
    );
}

#[test]
fn an_outgoing_line_is_typed_when_it_cannot_encode_or_is_past_the_cap() {
    let mut graph = encode_graph();
    graph.nodes[0]
        .props
        .insert("score".to_string(), CypherValue::Float(f64::NAN));
    let refused = CodecRequest::Encode(EncodeParams {
        files: files()
            .into_iter()
            .map(|f| WireFile::Inline(Cow::Owned(f)))
            .collect(),
        graph: Cow::Owned(graph),
        ontology: WireOntology::None,
        ..EncodeParams::default()
    })
    .to_line(1)
    .unwrap_err();
    assert!(
        matches!(&refused, OutgoingLineError::Unencodable { detail } if detail.contains("finite")),
        "{refused:?}"
    );

    let big = CodecRequest::Decode(DecodeParams {
        files: vec![WireFile::Inline(Cow::Owned(FolderFile {
            path: "a".into(),
            bytes: Vec::new(),
        }))],
        ontology: WireOntology::None,
        ..DecodeParams::default()
    });
    let line = big.to_line(1).unwrap();
    let cap = line.len() as u64 - 1;
    let frame = RequestFrame {
        jsonrpc: JSONRPC_VERSION,
        id: 1,
        method: big.method().as_str(),
        params: &big,
    };
    assert_eq!(
        capped_line(&frame, cap),
        Err(OutgoingLineError::TooLarge { cap })
    );
}

#[test]
fn codec_error_codes_are_one_table() {
    for kind in CodecErrorKind::ALL {
        assert_eq!(error_kind(error_code(kind)), Some(kind));
    }
    assert_eq!(error_kind(INVALID_PARAMS), None);
}

#[test]
fn select_keeps_the_declared_extensions_by_default() {
    let paths = select_paths();
    let (outcome, answers) = session(
        &[
            init_line(1),
            select_line(2, &paths, None),
            select_line(3, &[], None),
        ],
        MAX_CODEC_MESSAGE_BYTES,
    );
    assert_eq!(outcome, Ok(()));
    let selected: SelectResult = decode_response(answers[1].as_bytes(), 2).unwrap();
    assert_eq!(selected.paths, ["a.txt", "sub/c.txt"]);
    let empty: SelectResult = decode_response(answers[2].as_bytes(), 3).unwrap();
    assert!(empty.paths.is_empty());
    assert_eq!(
        serde_json::from_str::<Value>(&answers[1]).unwrap()["result"],
        json!({"paths": ["a.txt", "sub/c.txt"]})
    );
}

#[test]
fn an_overriding_select_sees_the_ontology_and_refuses_typed() {
    let paths = select_paths();
    let ontology = ontology();
    let (outcome, answers) = session_with(
        Picky(info()),
        &[
            init_line(1),
            select_line(2, &paths, None),
            select_line(3, &paths, Some(&ontology)),
            select_line(4, &["bad".to_string()], None),
            select_line(5, &paths, Some(&ontology)),
        ],
        MAX_CODEC_MESSAGE_BYTES,
    );
    assert_eq!(outcome, Ok(()));
    let without: SelectResult = decode_response(answers[1].as_bytes(), 2).unwrap();
    assert!(without.paths.is_empty());
    let with: SelectResult = decode_response(answers[2].as_bytes(), 3).unwrap();
    assert_eq!(with.paths, [".env", "CODEOWNERS"]);
    assert_eq!(
        decode_response::<SelectResult>(answers[3].as_bytes(), 4),
        Err(CodecWireError::Codec(CodecError::malformed(
            "bad: unreadable name"
        )))
    );
    let again: SelectResult = decode_response(answers[4].as_bytes(), 5).unwrap();
    assert_eq!(again, with, "a refusal keeps the session");
}

#[test]
fn select_params_are_closed_and_the_ontology_optional() {
    let params = decode_request(select_line(1, &["a.txt".to_string()], None).as_bytes())
        .unwrap()
        .params
        .unwrap();
    assert_eq!(params, json!({"paths": ["a.txt"]}));
    let refused =
        CodecRequest::from_parts("select", Some(&*raw(json!({"paths": [], "x": 1})))).unwrap_err();
    assert_eq!(refused.code, INVALID_PARAMS);
    let refused = CodecRequest::from_parts("select", Some(&*raw(json!({})))).unwrap_err();
    assert_eq!(refused.code, INVALID_PARAMS);
    let (outcome, _) = session(&[select_line(1, &[], None)], MAX_CODEC_MESSAGE_BYTES);
    assert_eq!(
        outcome,
        Err("'select' before 'initialize' (error -32600)".to_string())
    );
}

/// A codec that refuses every call with a message far past any small cap.
#[derive(Debug)]
struct Verbose(CodecInfo);

impl FolderCodec for Verbose {
    fn info(&self) -> &CodecInfo {
        &self.0
    }

    fn decode(&self, _: DecodeInput<'_>) -> Result<Decoded, FolderCodecError> {
        Err(CodecError::unsupported("x".repeat(10_000)).into())
    }

    fn encode(&self, _: EncodeInput<'_>) -> Result<Encoded, FolderCodecError> {
        Err(CodecError::unsupported("x".repeat(10_000)).into())
    }

    fn check(
        &self,
        _: &[String],
        _: &[FolderFile],
        _: &GraphDelta,
        _: Option<&CodecOntology>,
    ) -> Result<CheckAnswer, FolderCodecError> {
        Err(CodecError::unsupported("x".repeat(10_000)).into())
    }
}

/// Every outgoing line rides the one capped encoder: a codec refusal whose
/// message would carry its line past the cap answers a capped line that
/// keeps the refusal's code, so the host reads a refusal — never an
/// oversized line it would take for a broken session — and the session
/// goes on.
#[test]
fn an_oversized_codec_refusal_answers_a_capped_refusal() {
    let cap = 4096;
    let (outcome, answers) = session_with(
        Verbose(info()),
        &[
            init_line(1),
            decode_line(2, &files(), None),
            decode_line(3, &files(), None),
        ],
        cap,
    );
    assert_eq!(outcome, Ok(()));
    assert_eq!(answers.len(), 3);
    for (id, answer) in [(2, &answers[1]), (3, &answers[2])] {
        assert!(answer.len() as u64 <= cap, "{} bytes", answer.len());
        assert_eq!(
            decode_response::<CodecGraph>(answer.as_bytes(), id),
            Err(CodecWireError::Codec(CodecError::unsupported(
                TOO_LARGE_REFUSAL
            )))
        );
    }
}

/// The session's own refusals ride the same capped encoder: a refusal
/// quoting a request line near the cap keeps its JSON-RPC code under it.
#[test]
fn an_oversized_session_refusal_keeps_its_code_under_the_cap() {
    let cap = 4096;
    let request = |method: &str| {
        json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": {}}).to_string()
    };
    // The request fills the cap exactly, so its refusal — which quotes
    // the method — cannot fit uncapped.
    let method = "m".repeat(cap as usize - request("").len());
    let line = request(&method);
    assert_eq!(line.len() as u64, cap);
    let (outcome, answers) = session(&[line], cap);
    assert!(outcome.unwrap_err().contains("unknown codec method"));
    assert!(answers[0].len() as u64 <= cap, "{} bytes", answers[0].len());
    assert!(matches!(
        decode_response::<InitializeResult>(answers[0].as_bytes(), 1),
        Err(CodecWireError::Rpc(RpcError {
            code: METHOD_NOT_FOUND,
            ref message,
        })) if message == TOO_LARGE_REFUSAL
    ));
}
