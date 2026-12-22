//! The in-process loopback: a codec served through it answers every
//! method exactly as it does in process, its refusals typed.

use super::*;

fn looped() -> Loopback<Fake> {
    Loopback::new(&CodecSettings::default(), |_| Ok(Fake::new())).unwrap()
}

#[test]
fn a_looped_codec_answers_every_method_as_in_process() {
    let (direct, looped) = (Fake::new(), looped());
    assert_eq!(looped.info(), direct.info());
    let paths = select_paths();
    assert_eq!(
        looped.select(&paths, None).unwrap(),
        direct.select(&paths, None).unwrap()
    );
    let files = files();
    let ontology = ontology();
    let state = CodecState(serde_json::Map::from_iter([(
        "keys".to_string(),
        json!({"File": "path"}),
    )]));
    let decode = DecodeInput {
        files: &files,
        ontology: Some(&ontology),
        state: &state,
        value_encoding: 4,
    };
    assert_eq!(
        looped.decode(decode).unwrap(),
        direct.decode(decode).unwrap()
    );
    let graph = encode_graph();
    let vector_properties = BTreeSet::from([("Doc".to_string(), "embedding".to_string())]);
    let encode = EncodeInput {
        files: &files,
        graph: &graph,
        ontology: None,
        state: &state,
        vector_properties: &vector_properties,
    };
    assert_eq!(
        looped.encode(encode).unwrap(),
        direct.encode(encode).unwrap()
    );
    let delta = delta();
    let asked = ["a.txt".to_string()];
    assert_eq!(
        looped.check(&[], &[], &delta, None).unwrap(),
        direct.check(&[], &[], &delta, None).unwrap()
    );
    assert_eq!(
        looped.check(&asked, &files, &delta, None).unwrap(),
        CheckAnswer::Admit
    );
    assert_eq!(
        looped.implicit_keys(&state).unwrap(),
        direct.implicit_keys(&state).unwrap()
    );
    let rels = encode_rels();
    assert_eq!(
        looped.legacy_rel_identities(&rels).unwrap(),
        direct.legacy_rel_identities(&rels).unwrap()
    );
}

#[test]
fn a_looped_refusal_stays_typed_and_a_failure_is_the_transports() {
    let looped = looped();
    let none = CodecState::default();
    let refused = looped
        .decode(DecodeInput {
            files: &[],
            ontology: None,
            state: &none,
            value_encoding: 4,
        })
        .unwrap_err();
    assert_eq!(
        refused,
        FolderCodecError::Codec(CodecError::malformed("no files"))
    );
    let broken = CodecState(serde_json::Map::from_iter([(
        "keys".to_string(),
        json!([1]),
    )]));
    assert!(matches!(
        looped.implicit_keys(&broken),
        Err(FolderCodecError::Transport(message)) if message.contains("-32603")
    ));
    assert_eq!(looped.select(&[], None).unwrap(), Vec::<String>::new());
}

#[test]
fn a_looped_codec_refusing_its_settings_never_opens() {
    let refused = Loopback::new(&CodecSettings::default(), |_| -> Result<Fake, _> {
        Err(CodecError::malformed("no settings").into())
    })
    .unwrap_err();
    assert_eq!(
        refused,
        FolderCodecError::Codec(CodecError::malformed("no settings"))
    );
}
