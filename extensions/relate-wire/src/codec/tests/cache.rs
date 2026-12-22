use super::*;

fn decode_wire_line(id: u64, files: Vec<WireFile<'_>>) -> String {
    CodecRequest::Decode(DecodeParams {
        files,
        ..DecodeParams::default()
    })
    .to_line(id)
    .unwrap()
}

#[test]
fn child_session_caches_files_and_ontology_across_select_decode_check_and_encode() {
    let mut session = caching_session(DEFAULT_SESSION_CACHE_BYTES);
    let (init_ok, init_out) = answer_one(&mut session, &init_line(1));
    assert!(init_ok.is_ok());
    let initialized: InitializeResult = decode_response(init_out.trim_end().as_bytes(), 1).unwrap();
    assert!(initialized.into_info().unwrap().session_cache);

    let ont = CodecOntology(json!({"nodes": {"File": {}}}));
    let ont_sha = ontology_sha256(&ont);
    let file = FolderFile {
        path: "a.txt".into(),
        bytes: b"alpha\n".to_vec(),
    };
    let file_sha = bytes_sha256(&file.bytes);

    let select_req = CodecRequest::select(&["a.txt".into()], Some(&ont))
        .to_line(2)
        .unwrap();
    let (res, out) = answer_one(&mut session, &select_req);
    assert!(res.is_ok());
    let selected: SelectResult = decode_response(out.trim_end().as_bytes(), 2).unwrap();
    assert_eq!(selected.paths, ["a.txt"]);

    let decode_req = CodecRequest::Decode(DecodeParams {
        files: vec![WireFile::inline(&file)],
        ontology: WireOntology::cached(ont_sha.clone()).unwrap(),
        ..DecodeParams::default()
    })
    .to_line(3)
    .unwrap();
    let (res, out) = answer_one(&mut session, &decode_req);
    assert!(res.is_ok());
    let decoded: DecodeResult = decode_response(out.trim_end().as_bytes(), 3).unwrap();
    assert_eq!(decoded.nodes.len(), 1);
    assert_eq!(decoded.nodes[0].props["ontology"], CypherValue::Bool(true));

    let check_req = CodecRequest::Check(CheckParams {
        paths: Cow::Owned(vec!["a.txt".into()]),
        files: vec![WireFile::cached("a.txt", file_sha.clone()).unwrap()],
        delta: Cow::Owned(delta()),
        ontology: WireOntology::cached(ont_sha.clone()).unwrap(),
    })
    .to_line(4)
    .unwrap();
    let (res, out) = answer_one(&mut session, &check_req);
    assert!(res.is_ok());
    let checked: CheckAnswer = decode_response(out.trim_end().as_bytes(), 4).unwrap();
    assert_eq!(checked, CheckAnswer::Admit);

    let graph = encode_graph();
    let encode_req = CodecRequest::Encode(EncodeParams {
        files: vec![WireFile::cached("a.txt", file_sha).unwrap()],
        graph: Cow::Borrowed(&graph),
        ontology: WireOntology::cached(ont_sha).unwrap(),
        ..EncodeParams::default()
    })
    .to_line(5)
    .unwrap();
    let (res, out) = answer_one(&mut session, &encode_req);
    assert!(res.is_ok());
    let encoded: EncodeResult = decode_response(out.trim_end().as_bytes(), 5).unwrap();
    assert_eq!(encoded.keys[0].key, "a.txt#1");
}

#[test]
fn bounded_session_cache_evicts_lru_and_keeps_session_alive_on_cache_miss() {
    let f1 = FolderFile {
        path: "a.txt".into(),
        bytes: b"1111111111".to_vec(),
    };
    let f2 = FolderFile {
        path: "b.txt".into(),
        bytes: b"2222222222".to_vec(),
    };
    let f3 = FolderFile {
        path: "c.txt".into(),
        bytes: b"3333333333".to_vec(),
    };
    let s1 = bytes_sha256(&f1.bytes);
    let s2 = bytes_sha256(&f2.bytes);
    let s3 = bytes_sha256(&f3.bytes);

    let mut session = caching_session(20);
    assert!(answer_one(&mut session, &init_line(1)).0.is_ok());

    let req2 = decode_wire_line(2, vec![WireFile::inline(&f1), WireFile::inline(&f2)]);
    assert!(answer_one(&mut session, &req2).0.is_ok());

    let touch_f1 = decode_wire_line(3, vec![WireFile::cached("a.txt", s1.clone()).unwrap()]);
    let (res, out) = answer_one(&mut session, &touch_f1);
    assert!(res.is_ok());
    assert!(decode_response::<DecodeResult>(out.trim_end().as_bytes(), 3).is_ok());

    let insert_f3 = decode_wire_line(4, vec![WireFile::inline(&f3)]);
    assert!(answer_one(&mut session, &insert_f3).0.is_ok());

    let miss_f2 = decode_wire_line(5, vec![WireFile::cached("b.txt", s2.clone()).unwrap()]);
    let (res, out) = answer_one(&mut session, &miss_f2);
    assert!(res.is_ok());
    assert!(matches!(
        decode_response::<DecodeResult>(out.trim_end().as_bytes(), 5),
        Err(CodecWireError::CacheMiss { ref message }) if message.contains("b.txt")
    ));

    let still_hit_f1_f3 = decode_wire_line(
        6,
        vec![
            WireFile::cached("a.txt", s1).unwrap(),
            WireFile::cached("c.txt", s3).unwrap(),
        ],
    );
    let (res, out) = answer_one(&mut session, &still_hit_f1_f3);
    assert!(res.is_ok());
    let decoded: DecodeResult = decode_response(out.trim_end().as_bytes(), 6).unwrap();
    assert_eq!(decoded.nodes.len(), 2);

    let retry_f2 = decode_wire_line(7, vec![WireFile::inline(&f2)]);
    let (res, out) = answer_one(&mut session, &retry_f2);
    assert!(res.is_ok());
    assert!(decode_response::<DecodeResult>(out.trim_end().as_bytes(), 7).is_ok());
}

#[test]
fn inline_file_in_same_request_never_evicts_cached_ref_before_resolution() {
    let small = FolderFile {
        path: "small.txt".into(),
        bytes: b"small!".to_vec(),
    };
    let big = FolderFile {
        path: "big.txt".into(),
        bytes: b"0123456789abcdef".to_vec(),
    };
    let small_sha = bytes_sha256(&small.bytes);

    let mut session = caching_session(16);
    assert!(answer_one(&mut session, &init_line(1)).0.is_ok());

    let seed = decode_wire_line(2, vec![WireFile::inline(&small)]);
    assert!(answer_one(&mut session, &seed).0.is_ok());

    let combined = decode_wire_line(
        3,
        vec![
            WireFile::inline(&big),
            WireFile::cached("small.txt", small_sha).unwrap(),
        ],
    );
    let (res, out) = answer_one(&mut session, &combined);
    assert!(res.is_ok());
    let decoded: DecodeResult = decode_response(out.trim_end().as_bytes(), 3).unwrap();
    assert_eq!(decoded.nodes.len(), 2);
}

#[test]
fn non_caching_codec_refuses_cached_references_as_invalid_params() {
    let mut session = fake_session();
    assert!(answer_one(&mut session, &init_line(1)).0.is_ok());

    let digest = bytes_sha256(b"alpha\n");
    let req = CodecRequest::Decode(DecodeParams {
        files: vec![WireFile::cached("a.txt", digest).unwrap()],
        ..DecodeParams::default()
    })
    .to_line(2)
    .unwrap();
    let (res, out) = answer_one(&mut session, &req);
    assert!(matches!(
        res,
        Err(SessionError::Refused {
            code: INVALID_PARAMS,
            ..
        })
    ));
    assert!(matches!(
        decode_response::<DecodeResult>(out.trim_end().as_bytes(), 2),
        Err(CodecWireError::Rpc(RpcError {
            code: INVALID_PARAMS,
            ..
        }))
    ));
}

#[test]
fn cached_ref_before_identical_inline_file_in_same_request_resolves() {
    let file = FolderFile {
        path: "first.txt".into(),
        bytes: b"shared\n".to_vec(),
    };
    let sha = bytes_sha256(&file.bytes);

    let mut session = caching_session(DEFAULT_SESSION_CACHE_BYTES);
    assert!(answer_one(&mut session, &init_line(1)).0.is_ok());

    let req = decode_wire_line(
        2,
        vec![
            WireFile::cached("alias.txt", sha).unwrap(),
            WireFile::inline(&file),
        ],
    );
    let (res, out) = answer_one(&mut session, &req);
    assert!(res.is_ok());
    let decoded: DecodeResult = decode_response(out.trim_end().as_bytes(), 2).unwrap();
    let keys: Vec<&str> = decoded.nodes.iter().map(|n| n.key.as_str()).collect();
    assert_eq!(keys, ["alias.txt", "first.txt"]);
}
