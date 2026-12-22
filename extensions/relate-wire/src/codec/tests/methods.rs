//! The handshake's settings and the two optional methods (ADR-0877):
//! settings reach the codec's construction and absent while empty, a
//! codec that refuses its settings ends the session typed, and
//! `implicitKeys` / `legacyRelIdentities` answer the codec's own.

use super::*;

fn settings() -> CodecSettings {
    CodecSettings(serde_json::Map::from_iter([(
        "bodies".to_string(),
        json!({"default": ["summary"]}),
    )]))
}

#[test]
fn initialize_carries_the_settings_only_when_set() {
    let params = |settings: &CodecSettings| {
        decode_request(
            CodecRequest::initialize(settings)
                .to_line(1)
                .unwrap()
                .as_bytes(),
        )
        .unwrap()
        .params
        .unwrap()
    };
    assert_eq!(
        params(&CodecSettings::default()),
        json!({"protocol": CODEC_PROTOCOL})
    );
    assert_eq!(
        params(&settings()),
        json!({"protocol": CODEC_PROTOCOL, "settings": {"bodies": {"default": ["summary"]}}})
    );
}

#[test]
fn the_codec_is_built_from_the_settings_initialize_carries() {
    let line = CodecRequest::initialize(&settings()).to_line(1).unwrap();
    let (outcome, answers) = session_opening(
        |settings: &CodecSettings| {
            let mut info = info();
            info.name = settings.0["bodies"]["default"][0]
                .as_str()
                .unwrap()
                .to_string();
            Ok(Fake(info))
        },
        &[line],
        MAX_CODEC_MESSAGE_BYTES,
    );
    assert_eq!(outcome, Ok(()));
    let initialized: InitializeResult = decode_response(answers[0].as_bytes(), 1).unwrap();
    assert_eq!(initialized.into_info().unwrap().name, "summary");
}

#[test]
fn settings_the_codec_refuses_end_the_session_typed() {
    let line = CodecRequest::initialize(&settings()).to_line(1).unwrap();
    let (outcome, answers) = session_opening(
        |_: &CodecSettings| -> Result<Fake, FolderCodecError> {
            Err(CodecError::malformed("unknown setting 'bodies'").into())
        },
        &[line, init_line(2)],
        MAX_CODEC_MESSAGE_BYTES,
    );
    assert!(outcome.unwrap_err().contains("unknown setting 'bodies'"));
    assert_eq!(answers.len(), 1, "the session ended on the refusal");
    assert_eq!(
        decode_response::<InitializeResult>(answers[0].as_bytes(), 1),
        Err(CodecWireError::Codec(CodecError::malformed(
            "unknown setting 'bodies'"
        )))
    );
}

#[test]
fn the_optional_methods_answer_the_codecs_own() {
    let state = CodecState(serde_json::Map::from_iter([(
        "keys".to_string(),
        json!({"Person": "name"}),
    )]));
    let rels = encode_rels();
    let (outcome, answers) = session(
        &[
            init_line(1),
            CodecRequest::implicit_keys(&state).to_line(2).unwrap(),
            CodecRequest::implicit_keys(&CodecState::default())
                .to_line(3)
                .unwrap(),
            CodecRequest::legacy_rel_identities(&rels)
                .to_line(4)
                .unwrap(),
        ],
        MAX_CODEC_MESSAGE_BYTES,
    );
    assert_eq!(outcome, Ok(()));
    let keys: ImplicitKeysResult = decode_response(answers[1].as_bytes(), 2).unwrap();
    assert_eq!(
        keys.keys,
        BTreeMap::from([("Person".to_string(), "name".to_string())])
    );
    assert_eq!(
        serde_json::from_str::<Value>(&answers[2]).unwrap()["result"],
        json!({"keys": {}})
    );
    let identities: LegacyRelIdentitiesResult = decode_response(answers[3].as_bytes(), 4).unwrap();
    assert_eq!(identities.identities, [Some("KNOWS".to_string()), None]);
    assert_eq!(
        serde_json::from_str::<Value>(&answers[3]).unwrap()["result"],
        json!({"identities": ["KNOWS", null]})
    );
    assert!(CodecMethod::ImplicitKeys.is_optional());
    assert!(CodecMethod::LegacyRelIdentities.is_optional());
    assert!(!CodecMethod::Decode.is_optional());
}

/// A codec call that fails without a codec answer is an internal error
/// on the wire — never dressed as a refusal of the data — and the
/// session goes on.
#[test]
fn a_codec_failure_answers_an_internal_error_and_the_session_continues() {
    let broken = CodecState(serde_json::Map::from_iter([(
        "keys".to_string(),
        json!(["not", "a", "map"]),
    )]));
    let (outcome, answers) = session(
        &[
            init_line(1),
            CodecRequest::implicit_keys(&broken).to_line(2).unwrap(),
            select_line(3, &["a.txt".to_string()], None),
        ],
        MAX_CODEC_MESSAGE_BYTES,
    );
    assert_eq!(outcome, Ok(()));
    assert!(matches!(
        decode_response::<ImplicitKeysResult>(answers[1].as_bytes(), 2),
        Err(CodecWireError::Rpc(RpcError {
            code: INTERNAL_ERROR,
            ..
        }))
    ));
    let selected: SelectResult = decode_response(answers[2].as_bytes(), 3).unwrap();
    assert_eq!(selected.paths, ["a.txt"]);
}

#[test]
fn a_wire_failure_is_a_folder_codec_failure_keeping_a_refusal_typed() {
    assert_eq!(
        FolderCodecError::from(CodecWireError::Codec(CodecError::unsupported("x"))),
        FolderCodecError::Codec(CodecError::unsupported("x"))
    );
    let mismatch = CodecWireError::IdMismatch {
        expected: 1,
        got: json!(2),
    };
    assert_eq!(
        FolderCodecError::from(mismatch.clone()),
        FolderCodecError::Transport(mismatch.to_string())
    );
}
