//! The codec's state, the value-encoding marker and the vector-indexed
//! properties on the wire (ADR-0877): carried additively — absent while
//! empty, an absent one read empty — and round-tripped both ways.

use super::*;

fn state() -> CodecState {
    CodecState(serde_json::Map::from_iter([(
        "learned".to_string(),
        json!({"Person": ["name"]}),
    )]))
}

fn vector_properties() -> BTreeSet<(String, String)> {
    BTreeSet::from([("Doc".to_string(), "embedding".to_string())])
}

/// The request a host writes and the params a child reads back, typed.
fn round_trip(request: &CodecRequest<'_>) -> (Value, CodecRequest<'static>) {
    let line = request.to_line(2).unwrap();
    let decoded = decode_request_as::<&RawValue>(line.as_bytes()).unwrap();
    let params: Value = serde_json::from_str(decoded.params.unwrap().get()).unwrap();
    let typed = CodecRequest::from_parts(&decoded.method, decoded.params).unwrap();
    (params, typed)
}

#[test]
fn decode_carries_the_state_and_the_value_encoding() {
    let files = files();
    let state = state();
    let request = CodecRequest::Decode(DecodeParams {
        files: inline_files(&files),
        state: Cow::Borrowed(&state),
        value_encoding: 2,
        ..DecodeParams::default()
    });
    let (params, typed) = round_trip(&request);
    assert_eq!(params["state"], json!({"learned": {"Person": ["name"]}}));
    assert_eq!(params["valueEncoding"], json!(2));
    assert_eq!(typed, request);
}

#[test]
fn encode_carries_the_state_and_the_vector_properties() {
    let files = files();
    let graph = encode_graph();
    let (state, pairs) = (state(), vector_properties());
    let request = CodecRequest::Encode(EncodeParams {
        files: inline_files(&files),
        graph: Cow::Borrowed(&graph),
        state: Cow::Borrowed(&state),
        vector_properties: Cow::Borrowed(&pairs),
        ..EncodeParams::default()
    });
    let (params, typed) = round_trip(&request);
    assert_eq!(params["state"], json!({"learned": {"Person": ["name"]}}));
    assert_eq!(params["vectorProperties"], json!([["Doc", "embedding"]]));
    assert_eq!(typed, request);
}

/// Empty, every additive member is absent — the wire a codec that keeps
/// no state, and a store without vector indexes, always saw. The
/// value-encoding marker always rides `decode`, and a `decode` without
/// it is refused.
#[test]
fn empty_members_are_absent_from_the_params() {
    let files = files();
    let (params, _) = round_trip(&CodecRequest::Decode(DecodeParams {
        files: inline_files(&files),
        value_encoding: 4,
        ..DecodeParams::default()
    }));
    assert_eq!(
        params,
        json!({"files": [{"path": "a.txt", "bytes": "YWxwaGEK"}], "valueEncoding": 4})
    );
    let refused =
        CodecRequest::from_parts("decode", Some(&*raw(json!({"files": []})))).unwrap_err();
    assert_eq!(refused.code, INVALID_PARAMS);
    let (params, _) = round_trip(&CodecRequest::Encode(EncodeParams::default()));
    assert_eq!(
        params,
        json!({"files": [], "graph": {"nodes": [], "rels": []}})
    );
}

/// A result without state is the graph or the patch alone — the two
/// shapes cannot drift — and an answer without `state` reads empty.
#[test]
fn a_result_without_state_is_the_graph_or_patch_alone() {
    let graph = CodecGraph {
        nodes: vec![CodecNode {
            key: "a.txt".into(),
            labels: vec!["File".into()],
            props: IndexMap::new(),
        }],
        rels: Vec::new(),
    };
    let decoded = DecodeResult::from(Decoded {
        graph: graph.clone(),
        state: CodecState::default(),
    });
    assert_eq!(
        serde_json::to_value(&decoded).unwrap(),
        serde_json::to_value(&graph).unwrap()
    );
    let line = Response::success(json!(1), serde_json::to_value(&graph).unwrap()).to_line();
    let read: DecodeResult = decode_response(line.as_bytes(), 1).unwrap();
    assert_eq!(
        Decoded::from(read),
        Decoded {
            graph,
            state: CodecState::default()
        }
    );

    let patch = FolderPatch {
        writes: files(),
        deletes: vec!["gone.txt".into()],
        keys: vec![NodeKey {
            id: 3,
            key: "a.txt#1".into(),
        }],
    };
    let encoded = EncodeResult::from(Encoded {
        patch: patch.clone(),
        state: CodecState::default(),
    });
    assert_eq!(
        serde_json::to_value(&encoded).unwrap(),
        serde_json::to_value(&patch).unwrap()
    );
    let with_state = EncodeResult::from(Encoded {
        patch: patch.clone(),
        state: state(),
    });
    let line = Response::success(json!(1), serde_json::to_value(&with_state).unwrap()).to_line();
    let read: EncodeResult = decode_response(line.as_bytes(), 1).unwrap();
    assert_eq!(
        Encoded::from(read),
        Encoded {
            patch,
            state: state()
        }
    );
}

/// A child answers the state its handler leaves: the host's to record.
#[test]
fn a_session_answers_the_handlers_state() {
    let files = files();
    let graph = encode_graph();
    let state = state();
    let lines = [
        init_line(1),
        CodecRequest::Decode(DecodeParams {
            files: inline_files(&files),
            state: Cow::Borrowed(&state),
            value_encoding: 2,
            ..DecodeParams::default()
        })
        .to_line(2)
        .unwrap(),
        CodecRequest::Encode(EncodeParams {
            files: inline_files(&files),
            graph: Cow::Borrowed(&graph),
            state: Cow::Borrowed(&state),
            ..EncodeParams::default()
        })
        .to_line(3)
        .unwrap(),
    ];
    let (outcome, answers) = session(&lines, MAX_CODEC_MESSAGE_BYTES);
    assert_eq!(outcome, Ok(()));
    let decoded: DecodeResult = decode_response(answers[1].as_bytes(), 2).unwrap();
    assert_eq!(decoded.state, state);
    let encoded: EncodeResult = decode_response(answers[2].as_bytes(), 3).unwrap();
    assert_eq!(encoded.state, state);
}
