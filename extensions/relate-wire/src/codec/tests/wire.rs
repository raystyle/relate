use super::*;

#[test]
fn wire_file_accepts_inline_or_cached_and_rejects_ambiguous_or_bad_hex() {
    let file = FolderFile {
        path: "a.txt".into(),
        bytes: b"alpha\n".to_vec(),
    };
    let digest = bytes_sha256(&file.bytes);
    assert_eq!(digest.len(), 64);

    let inline_json = serde_json::to_value(WireFile::inline(&file)).unwrap();
    assert_eq!(inline_json, json!({"path": "a.txt", "bytes": "YWxwaGEK"}));
    assert_eq!(
        serde_json::from_value::<WireFile<'static>>(inline_json).unwrap(),
        WireFile::Inline(Cow::Owned(file))
    );

    let cached_json =
        serde_json::to_value(WireFile::cached("a.txt", digest.clone()).unwrap()).unwrap();
    assert_eq!(cached_json, json!({"path": "a.txt", "sha256": digest}));
    assert_eq!(
        serde_json::from_value::<WireFile<'static>>(cached_json).unwrap(),
        WireFile::cached("a.txt", digest.clone()).unwrap()
    );

    assert!(serde_json::from_value::<WireFile<'static>>(json!({
        "path": "a.txt",
        "bytes": "YWxwaGEK",
        "sha256": digest
    }))
    .is_err());
    assert!(serde_json::from_value::<WireFile<'static>>(json!({
        "path": "a.txt",
        "sha256": digest,
        "extra": 1
    }))
    .is_err());
    assert!(serde_json::from_value::<WireFile<'static>>(json!({"path": "a.txt"})).is_err());

    let bad_file_sha = CodecRequest::from_parts(
        "decode",
        Some(&*raw(json!({
            "files": [{"path": "a.txt", "sha256": "not-hex"}],
            "valueEncoding": 0
        }))),
    )
    .unwrap_err();
    assert_eq!(bad_file_sha.code, INVALID_PARAMS);

    let bad_ont_sha = CodecRequest::from_parts(
        "select",
        Some(&*raw(json!({"paths": [], "ontologySha256": "abc"}))),
    )
    .unwrap_err();
    assert_eq!(bad_ont_sha.code, INVALID_PARAMS);

    let both_ont = CodecRequest::from_parts(
        "select",
        Some(&*raw(json!({
            "paths": [],
            "ontology": {"nodes": {}},
            "ontologySha256": digest
        }))),
    )
    .unwrap_err();
    assert_eq!(both_ont.code, INVALID_PARAMS);
}

#[test]
fn ontology_sha256_is_invariant_to_object_key_order() {
    let mut a = serde_json::Map::new();
    a.insert("z".into(), json!({"b": 2, "a": 1}));
    a.insert("a".into(), json!([1, {"y": true, "x": false}]));

    let mut b = serde_json::Map::new();
    b.insert("a".into(), json!([1, {"x": false, "y": true}]));
    b.insert("z".into(), json!({"a": 1, "b": 2}));

    assert_eq!(
        ontology_sha256(&CodecOntology(Value::Object(a))),
        ontology_sha256(&CodecOntology(Value::Object(b)))
    );
}

#[test]
fn wire_digests_normalize_uppercase_to_lowercase_at_parse_and_construction() {
    let file = FolderFile {
        path: "a.txt".into(),
        bytes: b"alpha\n".to_vec(),
    };
    let ont = CodecOntology(json!({"nodes": {"File": {}}}));
    let file_sha = bytes_sha256(&file.bytes);
    let ont_sha = ontology_sha256(&ont);
    let upper_file = file_sha.to_ascii_uppercase();
    let upper_ont = ont_sha.to_ascii_uppercase();

    assert_eq!(
        WireFile::cached("a.txt", upper_file.clone()).unwrap(),
        WireFile::cached("a.txt", file_sha.clone()).unwrap()
    );
    assert_eq!(
        WireOntology::cached(upper_ont.clone()).unwrap(),
        WireOntology::cached(ont_sha.clone()).unwrap()
    );

    let parsed = CodecRequest::from_parts(
        "decode",
        Some(&*raw(json!({
            "files": [{"path": "a.txt", "sha256": upper_file}],
            "ontologySha256": upper_ont,
            "valueEncoding": 0
        }))),
    )
    .unwrap();
    assert_eq!(
        parsed,
        CodecRequest::Decode(DecodeParams {
            files: vec![WireFile::cached("a.txt", file_sha.clone()).unwrap()],
            ontology: WireOntology::cached(ont_sha.clone()).unwrap(),
            ..DecodeParams::default()
        })
    );

    let mut session = caching_session(DEFAULT_SESSION_CACHE_BYTES);
    assert!(answer_one(&mut session, &init_line(1)).0.is_ok());
    let seed = decode_line(2, std::slice::from_ref(&file), Some(&ont));
    assert!(answer_one(&mut session, &seed).0.is_ok());

    let raw_upper_req = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "decode",
        "params": {
            "files": [{"path": "a.txt", "sha256": upper_file}],
            "ontologySha256": upper_ont,
            "valueEncoding": 0
        }
    })
    .to_string();
    let (res, out) = answer_one(&mut session, &raw_upper_req);
    assert!(res.is_ok());
    let decoded: DecodeResult = decode_response(out.trim_end().as_bytes(), 3).unwrap();
    assert_eq!(decoded.nodes.len(), 1);
    assert_eq!(decoded.nodes[0].props["ontology"], CypherValue::Bool(true));
}
